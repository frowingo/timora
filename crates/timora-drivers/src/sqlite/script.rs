//! Runs what the user wrote, one statement after the other.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use rusqlite::{
    Batch, Connection, Statement, fallible_iterator::FallibleIterator as _, types::ValueRef,
};
use timora_core::{
    Column, DriverError, ErrorKind, Interrupted, QueryOutput, Row, RowCount, ServerMessage, Value,
};
use tokio::{
    runtime::Handle,
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
};
use tokio_util::sync::CancellationToken;

use super::{
    failed,
    scanner::{Piece, State},
    worker::Worker,
};

/// What the thread of SQLite may be ahead of the interface.
const WAITING_ROWS: usize = 256;

/// The same in KB, because rows can be large. One that is larger waits alone.
const WAITING_SIZE: u32 = 16 * 1024;

enum Part {
    Table(Vec<Column>),
    /// Gives back its part of [`WAITING_SIZE`] when it is taken.
    Row(Row, OwnedSemaphorePermit),
    Message(ServerMessage),
}

pub(super) async fn run(
    worker: &mut Worker,
    text: &str,
    output: &mut QueryOutput,
    cancel: &CancellationToken,
) -> Result<(), DriverError> {
    let (parts, waiting) = mpsc::channel(WAITING_ROWS);
    let is_full = Arc::new(AtomicBool::new(false));
    // Also ends the statement when nobody listens to its output any more.
    let stop = cancel.child_token();
    let script = Script {
        text: text.to_owned(),
        parts,
        is_full: Arc::clone(&is_full),
        value_limit: output.value_limit(),
        space: Arc::new(Semaphore::new(WAITING_SIZE as usize)),
        runtime: Handle::current(),
    };
    let working = worker.run(&stop, move |connection, cancel| {
        script.run(connection, cancel)
    });
    let delivering = async {
        let delivered = deliver(waiting, output, &is_full, &stop).await;
        if delivered.is_err() {
            stop.cancel();
        }
        delivered
    };
    let (worked, delivered) = tokio::join!(working, delivering);
    worked?;
    Ok(delivered?)
}

async fn deliver(
    mut waiting: mpsc::Receiver<Part>,
    output: &mut QueryOutput,
    is_full: &AtomicBool,
    stop: &CancellationToken,
) -> Result<(), Interrupted> {
    loop {
        let part = tokio::select! {
            biased;
            () = stop.cancelled() => return Err(Interrupted),
            () = output.batch_due() => {
                output.flush().await?;
                continue;
            }
            part = waiting.recv() => part,
        };
        match part {
            Some(Part::Table(_)) if output.row_limit_reached() => {}
            Some(Part::Table(columns)) => output.start_table(columns).await?,
            Some(Part::Row(row, _space)) => {
                output.row(row).await?;
                is_full.store(output.row_limit_reached(), Ordering::Relaxed);
            }
            Some(Part::Message(message)) => output.message(message).await?,
            None => return Ok(()),
        }
    }
}

struct Script {
    text: String,
    parts: mpsc::Sender<Part>,
    /// The limit of rows or of their size was reached.
    is_full: Arc<AtomicBool>,
    value_limit: usize,
    space: Arc<Semaphore>,
    runtime: Handle,
}

impl Script {
    /// Stops at the first statement that fails. What the ones before it did stays, unless
    /// the user began a transaction.
    fn run(self, connection: &Connection, cancel: &CancellationToken) -> Result<(), DriverError> {
        if self.text.contains('\0') {
            // SQLite would take it for the end and ignore the rest.
            return Err(DriverError::new(
                ErrorKind::Server,
                "The query contains a NUL character.",
            ));
        }
        let mut statements = Batch::new(connection, &self.text);
        let mut position = 0;
        loop {
            if cancel.is_cancelled() {
                return Err(DriverError::cancelled());
            }
            let next = statements
                .next()
                .map_err(|error| self.refused(error, position))?;
            let Some(statement) = next else {
                return Ok(());
            };
            let (start, verb) = self.locate(&statement, &mut position);
            let had_transaction = !connection.is_autocommit();
            if let Err(mut error) = self.step(connection, statement, verb) {
                if error.kind != ErrorKind::Cancelled {
                    error.line = Some(line(&self.text, start));
                }
                // Some errors, and stopping a change, end the transaction as well.
                if had_transaction && connection.is_autocommit() {
                    error
                        .message
                        .push_str(" The open transaction was rolled back.");
                }
                return Err(error);
            }
        }
    }

    fn step(
        &self,
        connection: &Connection,
        mut statement: Statement<'_>,
        verb: Option<&str>,
    ) -> Result<(), DriverError> {
        if statement.parameter_count() > 0 {
            return Err(DriverError::new(
                ErrorKind::Server,
                "The query has a parameter, such as “?” or “:id”. Write the value instead.",
            ));
        }
        let only_reads = statement.readonly();
        let columns = columns(&statement);
        let count = columns.len();
        if count > 0 {
            self.send(Part::Table(columns))?;
        }
        let mut rows = statement.raw_query();
        while let Some(row) = rows.next().map_err(failed)? {
            // Stopping a change that returns rows could undo it.
            if only_reads && self.is_full.load(Ordering::Relaxed) {
                break;
            }
            let values = (0..count).map(|index| {
                let stored = row.get_ref(index)?;
                Ok(value(stored, self.value_limit))
            });
            let values = values.collect::<Result<Row, _>>().map_err(failed)?;
            self.send_row(values)?;
        }
        drop(rows);
        if let Some(verb) = verb.filter(|_| !only_reads) {
            let rows = connection.changes();
            let unit = if rows == 1 { "row" } else { "rows" };
            let text = format!("{} {unit} {verb}", RowCount::Exact(rows));
            self.send(Part::Message(ServerMessage::info(text)))?;
        }
        Ok(())
    }

    /// Waits while the rows before it take too much memory. If nobody listens any more,
    /// they are dropped and there is space again.
    fn send_row(&self, row: Row) -> Result<(), DriverError> {
        let size = row.iter().map(Value::size).sum::<usize>() / 1024;
        let size = u32::try_from(size).unwrap_or(u32::MAX).min(WAITING_SIZE);
        let space = Arc::clone(&self.space).acquire_many_owned(size);
        let space = self.runtime.block_on(space);
        self.send(Part::Row(row, space.map_err(|_| DriverError::cancelled())?))
    }

    /// Fails when the query was cancelled.
    fn send(&self, part: Part) -> Result<(), DriverError> {
        let sent = self.parts.blocking_send(part);
        sent.map_err(|_| DriverError::cancelled())
    }

    /// Where the statement begins, and what it does to rows. `position` is the end of the
    /// one before.
    fn locate(&self, statement: &Statement<'_>, position: &mut usize) -> (usize, Option<&str>) {
        // Without parameters it is the text as it was written.
        let own = statement.expanded_sql().unwrap_or_default();
        let rest = self.text.get(*position..).unwrap_or_default();
        let start = *position + rest.find(&own).unwrap_or(0);
        *position = (start + own.len()).min(self.text.len());

        let own = self.text.get(start..*position).unwrap_or_default();
        let (mut first, mut verb, mut depth) = (None, None, 0_i32);
        State::Code.scan(own, |piece, range| {
            if piece == Piece::Comment {
                return;
            }
            let text = own.get(range.clone()).unwrap_or_default();
            let is_first = first.is_none();
            let begin = *first.get_or_insert((range.start, text));
            match text {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            // After `WITH` it comes behind the queries in brackets.
            let can_be = is_first || begin.1.eq_ignore_ascii_case("WITH") && depth == 0;
            if verb.is_none() && can_be && piece == Piece::Word {
                verb = match text.to_ascii_uppercase().as_str() {
                    "INSERT" | "REPLACE" => Some("inserted"),
                    "UPDATE" => Some("updated"),
                    "DELETE" => Some("deleted"),
                    _ => None,
                };
            }
        });
        (start + first.map_or(0, |(offset, _)| offset), verb)
    }

    /// An error in the text itself. SQLite often knows the place. If not, it is the
    /// statement after this position.
    fn refused(&self, error: rusqlite::Error, position: usize) -> DriverError {
        let known = match &error {
            rusqlite::Error::SqlInputError { sql, offset, .. } => {
                // It is the rest of the script from this statement on.
                let before = self.text.len().saturating_sub(sql.len());
                usize::try_from(*offset).ok().map(|offset| before + offset)
            }
            _ => None,
        };
        let place = known.unwrap_or_else(|| {
            let rest = self.text.get(position..).unwrap_or_default();
            let mut start = None;
            State::Code.scan(rest, |piece, range| {
                if piece == Piece::Word {
                    start.get_or_insert(position + range.start);
                }
            });
            start.unwrap_or(position)
        });
        DriverError {
            line: Some(line(&self.text, place)),
            ..failed(error)
        }
    }
}

/// The line of a place in the text, starting at 1.
fn line(text: &str, place: usize) -> u32 {
    let before = text.as_bytes().get(..place).unwrap_or(text.as_bytes());
    let breaks = before.iter().filter(|byte| **byte == b'\n').count();
    u32::try_from(breaks + 1).unwrap_or(u32::MAX)
}

fn columns(statement: &Statement<'_>) -> Vec<Column> {
    let columns = statement.columns();
    let columns = columns.map(|column| Column {
        name: column.name().to_owned(),
        // An expression has none.
        type_name: column.decl_type().unwrap_or_default().to_owned(),
    });
    columns.collect()
}

/// The value as it is stored, whatever the column was declared as. Of one with more than
/// `limit` bytes only the start is copied.
pub(super) fn value(value: ValueRef<'_>, limit: usize) -> Value {
    let cut = |start, size: usize| Value::Cut {
        start: Box::new(start),
        size: size as u64,
    };
    match value {
        ValueRef::Text(text) if text.len() > limit => {
            let start = text.get(..limit).unwrap_or_default();
            // Not in the middle of a character.
            let end = match std::str::from_utf8(start) {
                Err(error) if error.error_len().is_none() => error.valid_up_to(),
                _ => limit,
            };
            let start = String::from_utf8_lossy(start.get(..end).unwrap_or_default());
            cut(Value::Text(start.into_owned()), text.len())
        }
        ValueRef::Blob(bytes) if bytes.len() > limit => {
            let start = bytes.get(..limit).unwrap_or_default();
            cut(Value::Bytes(start.to_vec()), bytes.len())
        }
        ValueRef::Null => Value::Null,
        ValueRef::Integer(value) => Value::Int(value),
        ValueRef::Real(value) => Value::Float(value),
        ValueRef::Text(text) => Value::Text(String::from_utf8_lossy(text).into_owned()),
        ValueRef::Blob(bytes) => Value::Bytes(bytes.to_vec()),
    }
}
