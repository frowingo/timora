//! Runs drivers on Tokio threads for a caller that must not wait.
//!
//! The caller sends requests through a [`Session`] and reads [`Events`]. Both
//! work from any executor, such as the one of the UI thread.

use std::{
    panic::AssertUnwindSafe,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use futures_util::FutureExt;
use tokio::{
    runtime::{Builder, Runtime},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

use crate::{
    Connection, ConnectionOptions, DbObject, Driver, DriverError, EditableRows, ErrorKind, Folder,
    Interrupted, QueryEvent, QueryOutput, QueryRequest, Reach, RowChanges, RowsRequest, Saved,
    Table, TableDesign, TableRowCount,
};

/// Events waiting for the interface, per session. With batches of limited size this
/// bounds the memory a fast server can fill.
const EVENT_CAPACITY: usize = 8;

const WORKER_THREADS: usize = 2;

/// The threads that do all database work. The app needs one of these.
pub struct DriverRuntime {
    /// Only `None` while dropping.
    runtime: Option<Runtime>,
}

impl DriverRuntime {
    pub fn new() -> std::io::Result<Self> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(WORKER_THREADS)
            .thread_name("timora-driver")
            .enable_all()
            .build()?;
        Ok(Self {
            runtime: Some(runtime),
        })
    }

    /// Starts connecting and returns at once. The returned request finishes
    /// with [`Answer::Connected`]; requests sent before that wait for it.
    ///
    /// A session runs one request at a time, so a query tab and the explorer
    /// each need their own.
    pub fn open(
        &self,
        driver: Arc<dyn Driver>,
        options: ConnectionOptions,
    ) -> (Session, RequestHandle, Events) {
        let (jobs, job_queue) = mpsc::unbounded_channel();
        let (events, event_queue) = mpsc::channel(EVENT_CAPACITY);
        let session = Session {
            jobs,
            cancel: CancellationToken::new(),
        };
        let (connect, state) = session.new_request();
        if let Some(runtime) = &self.runtime {
            runtime.spawn(run_session(driver, options, state, job_queue, events));
        }
        (session, connect, Events { queue: event_queue })
    }
}

impl Drop for DriverRuntime {
    fn drop(&mut self) {
        // The default waits for blocking work such as a name lookup, which
        // would freeze the app when it quits.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Sends requests to one connection. No method waits.
///
/// Dropping it cancels what is running and closes the connection.
pub struct Session {
    jobs: mpsc::UnboundedSender<Job>,
    cancel: CancellationToken,
}

impl Session {
    pub fn list_databases(&self) -> RequestHandle {
        self.send(Command::Databases)
    }

    pub fn list_tables(&self, database: impl Into<String>) -> RequestHandle {
        self.send(Command::Tables(database.into()))
    }

    pub fn list_objects(
        &self,
        database: impl Into<String>,
        owner: Option<Table>,
        folder: Folder,
    ) -> RequestHandle {
        self.send(Command::Objects(database.into(), owner, folder))
    }

    pub fn describe_table(&self, database: impl Into<String>, table: Table) -> RequestHandle {
        self.send(Command::Design(database.into(), table))
    }

    pub fn read_rows(&self, request: RowsRequest) -> RequestHandle {
        self.send(Command::ReadRows(request))
    }

    pub fn save_rows(&self, changes: RowChanges) -> RequestHandle {
        self.send(Command::SaveRows(changes))
    }

    pub fn estimate_row_counts(&self, database: impl Into<String>) -> RequestHandle {
        self.send(Command::RowCounts(database.into()))
    }

    /// Runs the queries that follow on another database. The new one arrives as
    /// [`EventKind::DatabaseChanged`].
    pub fn use_database(&self, name: impl Into<String>) -> RequestHandle {
        self.send(Command::UseDatabase(name.into()))
    }

    pub fn run_query(&self, query: QueryRequest) -> RequestHandle {
        self.send(Command::Query(query))
    }

    fn send(&self, command: Command) -> RequestHandle {
        let (handle, request) = self.new_request();
        // Sending fails only after the session has ended, which the caller
        // learns from `Events::recv`.
        let _ = self.jobs.send(Job { request, command });
        handle
    }

    fn new_request(&self) -> (RequestHandle, RequestState) {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);

        let state = RequestState {
            id: RequestId(NEXT_ID.fetch_add(1, Ordering::Relaxed)),
            cancel: self.cancel.child_token(),
            abandoned: Arc::new(AtomicBool::new(false)),
        };
        (
            RequestHandle {
                state: state.clone(),
            },
            state,
        )
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Tells requests apart, across all sessions of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RequestId(u64);

/// The caller's interest in a request.
///
/// Dropping it cancels the request and drops every answer that has not been
/// read yet. Keep it where the answer is shown: closing the tab or replacing
/// the request then does the right thing.
#[must_use = "dropping the handle cancels the request"]
pub struct RequestHandle {
    state: RequestState,
}

impl RequestHandle {
    pub fn id(&self) -> RequestId {
        self.state.id
    }

    /// Asks the server to stop. The request still finishes with an event:
    /// usually [`ErrorKind::Cancelled`], or its result if that came first. The
    /// session can end after it, because not every driver can keep the
    /// connection.
    pub fn cancel(&self) {
        self.state.cancel.cancel();
    }
}

impl Drop for RequestHandle {
    fn drop(&mut self) {
        self.state.abandoned.store(true, Ordering::Release);
        self.state.cancel.cancel();
    }
}

/// What happened to the requests of one session, in order.
pub struct Events {
    queue: mpsc::Receiver<Envelope>,
}

impl Events {
    /// The next event of a request whose handle still exists. `None` means the
    /// session has ended: it failed to connect, lost its connection or was
    /// dropped. Every request sent before that has finished with an event.
    ///
    /// Read all the time: a full queue pauses the running query.
    pub async fn recv(&mut self) -> Option<Event> {
        loop {
            let envelope = self.queue.recv().await?;
            if !envelope.abandoned.load(Ordering::Acquire) {
                return Some(envelope.event);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub request: RequestId,
    pub kind: EventKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EventKind {
    /// Part of the output of a running query.
    Query(QueryEvent),
    /// Queries now run on this database. Comes after connecting and when it
    /// changes, also when a query did that, such as `USE`.
    DatabaseChanged(String),
    /// The last event of a request.
    Finished(Result<Answer, DriverError>),
}

/// The result of a request that succeeded.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Connected(Reach),
    Databases(Vec<String>),
    Tables(Vec<Table>),
    Objects(Vec<DbObject>),
    Design(TableDesign),
    Rows(EditableRows),
    Saved(Saved),
    RowCounts(Vec<TableRowCount>),
    DatabaseUsed,
    /// The query has ended; its output came before in [`EventKind::Query`].
    QueryDone,
}

struct Envelope {
    event: Event,
    abandoned: Arc<AtomicBool>,
}

#[derive(Clone)]
struct RequestState {
    id: RequestId,
    cancel: CancellationToken,
    abandoned: Arc<AtomicBool>,
}

struct Job {
    request: RequestState,
    command: Command,
}

enum Command {
    Databases,
    Tables(String),
    Objects(String, Option<Table>, Folder),
    Design(String, Table),
    ReadRows(RowsRequest),
    SaveRows(RowChanges),
    RowCounts(String),
    UseDatabase(String),
    Query(QueryRequest),
}

/// Sends the events of one request.
pub(crate) struct EventSink {
    events: mpsc::Sender<Envelope>,
    request: RequestState,
}

impl EventSink {
    /// Waits for room in the queue, but not longer than the request lives.
    pub(crate) async fn query(&self, event: QueryEvent) -> Result<(), Interrupted> {
        tokio::select! {
            biased;
            () = self.request.cancel.cancelled() => Err(Interrupted),
            sent = self.events.send(self.envelope(EventKind::Query(event))) => {
                sent.map_err(|_| Interrupted)
            }
        }
    }

    /// Reports the database if it is not the one in `known`.
    async fn database(&self, current: Option<&str>, known: &mut Option<String>) {
        let Some(current) = current.filter(|current| known.as_deref() != Some(current)) else {
            return;
        };
        // Nobody reads this one, so the next request has to say it.
        if self.request.abandoned.load(Ordering::Acquire) {
            return;
        }
        *known = Some(current.to_owned());
        let event = EventKind::DatabaseChanged(current.to_owned());
        let _ = self.events.send(self.envelope(event)).await;
    }

    async fn finish(&self, result: Result<Answer, DriverError>) {
        if !self.request.abandoned.load(Ordering::Acquire) {
            // Fails when nobody listens any more, which is fine.
            let _ = self
                .events
                .send(self.envelope(EventKind::Finished(result)))
                .await;
        }
    }

    fn envelope(&self, kind: EventKind) -> Envelope {
        Envelope {
            event: Event {
                request: self.request.id,
                kind,
            },
            abandoned: Arc::clone(&self.request.abandoned),
        }
    }
}

/// Owns a connection from opening to closing it.
async fn run_session(
    driver: Arc<dyn Driver>,
    options: ConnectionOptions,
    request: RequestState,
    mut jobs: mpsc::UnboundedReceiver<Job>,
    events: mpsc::Sender<Envelope>,
) {
    let sink = |request| EventSink {
        events: events.clone(),
        request,
    };

    let cancel = request.cancel.clone();
    let connected = tokio::select! {
        biased;
        () = cancel.cancelled() => Err(DriverError::cancelled()),
        connected = catch_panic(driver.connect(&options)) => connected.unwrap_or_else(Err),
    };
    // The password is not needed any longer.
    drop(options);

    let (mut connection, answer) = match connected {
        Ok(connection) => {
            let answer = Answer::Connected(connection.reach());
            (Some(connection), Ok(answer))
        }
        Err(error) => (None, Err(error)),
    };
    let mut database = None;
    let connecting = sink(request);
    if let Some(open) = &connection {
        connecting
            .database(open.current_database(), &mut database)
            .await;
    }
    connecting.finish(answer).await;

    while let Some(open) = &mut connection {
        let Some(Job { request, command }) = jobs.recv().await else {
            return;
        };
        let sink = sink(request.clone());
        let answer = if request.cancel.is_cancelled() {
            Err(DriverError::cancelled())
        } else {
            let work = run_command(open.as_mut(), command, &request, &events);
            match catch_panic(work).await {
                Ok(answer) => answer,
                Err(error) => {
                    // Its state is unknown after a panic.
                    connection = None;
                    Err(error)
                }
            }
        };
        if connection.as_ref().is_some_and(|open| !open.is_open()) {
            connection = None;
        }
        if let Some(open) = &connection {
            sink.database(open.current_database(), &mut database).await;
        }
        sink.finish(answer).await;
    }

    // Answer what is still waiting instead of leaving the interface to wait.
    jobs.close();
    while let Some(job) = jobs.recv().await {
        sink(job.request)
            .finish(Err(DriverError::connection_lost()))
            .await;
    }
}

async fn run_command(
    connection: &mut dyn Connection,
    command: Command,
    request: &RequestState,
    events: &mpsc::Sender<Envelope>,
) -> Result<Answer, DriverError> {
    let cancel = &request.cancel;
    match command {
        Command::Databases => connection
            .list_databases(cancel)
            .await
            .map(Answer::Databases),
        Command::Tables(database) => connection
            .list_tables(&database, cancel)
            .await
            .map(Answer::Tables),
        Command::Objects(database, owner, folder) => connection
            .list_objects(&database, owner.as_ref(), folder, cancel)
            .await
            .map(Answer::Objects),
        Command::Design(database, table) => connection
            .describe_table(&database, &table, cancel)
            .await
            .map(Answer::Design),
        Command::ReadRows(request) => connection
            .read_rows(&request, cancel)
            .await
            .map(Answer::Rows),
        Command::SaveRows(changes) => {
            Ok(Answer::Saved(connection.save_rows(&changes, cancel).await))
        }
        Command::RowCounts(database) => connection
            .estimate_row_counts(&database, cancel)
            .await
            .map(Answer::RowCounts),
        Command::UseDatabase(name) => connection
            .use_database(&name, cancel)
            .await
            .map(|()| Answer::DatabaseUsed),
        Command::Query(query) => {
            let sink = EventSink {
                events: events.clone(),
                request: request.clone(),
            };
            let before = connection.current_database().map(str::to_owned);
            if let Some(database) = &query.database
                && before.as_ref() != Some(database)
            {
                connection.use_database(database, cancel).await?;
            }
            connection.use_table(query.table.as_deref());
            let mut output = QueryOutput::new(sink, &query);
            let result = connection.run_query(&query.text, &mut output, cancel).await;
            // Rows that came before an error are worth showing.
            let flushed = output.flush().await;
            if let (Some(_), Some(before)) = (&query.database, before)
                && connection.is_open()
                && connection.current_database() != Some(&before)
            {
                // Also after a cancellation. If it fails, the event about the
                // current database says so.
                let _ = connection
                    .use_database(&before, &CancellationToken::new())
                    .await;
            }
            result?;
            flushed?;
            Ok(Answer::QueryDone)
        }
    }
}

/// A bug in a driver ends its connection, not the app.
async fn catch_panic<T>(work: impl Future<Output = T>) -> Result<T, DriverError> {
    AssertUnwindSafe(work).catch_unwind().await.map_err(|_| {
        DriverError::new(
            ErrorKind::Internal,
            "The database driver failed unexpectedly. Its connection was closed.",
        )
    })
}

#[cfg(test)]
mod tests;
