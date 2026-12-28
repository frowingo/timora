//! Runs SQLite on threads where waiting is allowed.
//!
//! SQLite works inside of this process: a query is a function that returns when it is
//! done. So every request runs on a blocking thread of Tokio, never on those that serve
//! the other connections.

use std::{
    io,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use rusqlite::{Connection, ErrorCode, InterruptHandle, OpenFlags};
use timora_core::{DriverError, ErrorKind};
use tokio::{
    task::{JoinError, spawn_blocking},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use super::failed;

/// How long a request may go on after it was cancelled, for example while it waits for
/// a disk in the network. The connection is given up then.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

/// How long to wait for another program that is writing, and how often to look.
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const LOCK_INTERVAL: Duration = Duration::from_millis(20);

pub(super) struct Worker {
    /// Taken out while a request runs.
    connection: Option<Connection>,
    /// The request that runs, for the function that waits for locks.
    current: Arc<Mutex<CancellationToken>>,
}

impl Worker {
    pub async fn open(path: &Path) -> Result<Self, DriverError> {
        let path = path.to_owned();
        let current = Arc::<Mutex<CancellationToken>>::default();
        let waiting = Arc::clone(&current);
        let opened = spawn_blocking(move || open(&path, waiting)).await;
        Ok(Self {
            connection: Some(opened.map_err(crashed)??),
            current,
        })
    }

    pub fn is_open(&self) -> bool {
        self.connection.is_some()
    }

    /// Runs `work`, which gets the token to look at between two statements. A statement
    /// that runs is interrupted.
    pub async fn run<T: Send + 'static>(
        &mut self,
        cancel: &CancellationToken,
        work: impl FnOnce(&mut Connection, &CancellationToken) -> Result<T, DriverError>
        + Send
        + 'static,
    ) -> Result<T, DriverError> {
        let mut connection = self
            .connection
            .take()
            .ok_or_else(DriverError::connection_lost)?;
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = cancel.clone();
        let interrupt = connection.get_interrupt_handle();
        let token = cancel.clone();
        let mut running = spawn_blocking(move || {
            let result = work(&mut connection, &token);
            (connection, result)
        });
        let done = tokio::select! {
            biased;
            done = &mut running => done,
            () = cancel.cancelled() => {
                let stopping = async {
                    tokio::select! {
                        biased;
                        done = &mut running => done,
                        never = keep_interrupting(&interrupt) => match never {},
                    }
                };
                match timeout(CANCEL_TIMEOUT, stopping).await {
                    Ok(done) => done,
                    // The thread closes the connection when it is done.
                    Err(_) => return Err(DriverError::cancelled()),
                }
            }
        };
        let (connection, result) = done.map_err(crashed)?;
        self.connection = Some(connection);
        // Waiting for a lock ends with an error about the lock.
        result.map_err(|error| match error.kind {
            ErrorKind::Server if cancel.is_cancelled() => DriverError::cancelled(),
            _ => error,
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Closing can write what is in the log of the database into its file.
        if let Some(connection) = self.connection.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn_blocking(move || drop(connection));
        }
    }
}

/// An interrupt between two statements has no effect, so one is not enough.
async fn keep_interrupting(interrupt: &InterruptHandle) -> std::convert::Infallible {
    loop {
        interrupt.interrupt();
        sleep(Duration::from_millis(10)).await;
    }
}

fn crashed(_: JoinError) -> DriverError {
    DriverError::new(
        ErrorKind::Internal,
        "The database driver failed unexpectedly. Its connection was closed.",
    )
}

fn open(path: &Path, current: Arc<Mutex<CancellationToken>>) -> Result<Connection, DriverError> {
    let shown = path.display();
    let problem = |text: String| DriverError::new(ErrorKind::File, text);
    // SQLite has the same words for all of these.
    match path.metadata() {
        Ok(found) if found.is_dir() => {
            return Err(problem(format!("{shown} is a folder.")));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(problem(format!("There is no file {shown}.")));
        }
        Err(error) => return Err(problem(format!("{shown} could not be read: {error}."))),
    }
    // Without the flag that creates a file. One that is write-protected can be read.
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let read = || {
        let mut connection = Connection::open_with_flags(path, flags)?;
        connection.busy_handler(Some(move |attempt: i32| {
            let waited = LOCK_INTERVAL * attempt.unsigned_abs();
            let current = current.lock().unwrap_or_else(PoisonError::into_inner);
            let cancelled = current.is_cancelled();
            drop(current);
            if cancelled || waited >= LOCK_TIMEOUT {
                return false;
            }
            std::thread::sleep(LOCK_INTERVAL);
            true
        }))?;
        // Only now SQLite looks into the file.
        connection.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
        Ok(connection)
    };
    read().map_err(|error: rusqlite::Error| {
        let message = match error.sqlite_error_code() {
            Some(ErrorCode::NotADatabase) => {
                format!("{shown} is not a SQLite database, or it is encrypted.")
            }
            _ => format!("{shown} could not be opened: {}.", failed(error).message),
        };
        problem(message)
    })
}
