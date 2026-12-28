use std::{mem, time::Duration};

use tokio::time::{Instant, sleep_until};

use crate::{Column, Document, DriverError, QueryRequest, Row, Value, bridge::EventSink};

/// The most messages delivered for one query. A loop that prints must not fill
/// the memory of the app.
pub const MESSAGE_LIMIT: usize = 1_000;

/// The most tables or lists of documents delivered for one query. Empty ones do
/// not count towards the row limit, and a loop can return any number of them.
pub const RESULT_LIMIT: usize = 100;

const BATCH_SIZE: usize = 200;

/// A batch with more bytes than this is sent before it is full, so that the batches
/// that wait for the interface cannot fill the memory.
const BATCH_BYTES: usize = 4 * 1024 * 1024;

/// How long a row may wait for its batch to fill up.
const BATCH_DELAY: Duration = Duration::from_millis(100);

/// What a running query produces, in the server's order.
#[derive(Clone, Debug, PartialEq)]
pub enum QueryEvent {
    /// A table begins. The rows up to the next result belong to it.
    TableStarted(Vec<Column>),
    Rows(Vec<Row>),
    /// A list of documents begins.
    DocumentsStarted,
    Documents(Vec<Document>),
    Message(ServerMessage),
    /// There are more messages than [`MESSAGE_LIMIT`]; the rest is dropped.
    MessageLimitReached,
    /// There are more results than [`RESULT_LIMIT`]; the rest is dropped.
    ResultLimitReached,
    /// There are more rows than the limit; the rest is dropped. The query may
    /// still be running.
    RowLimitReached(usize),
    /// The rows take too much memory, so there are only this many. The rest is dropped,
    /// as for [`RowLimitReached`](Self::RowLimitReached).
    SizeLimitReached(usize),
    /// What the query has cost so far, in request units.
    Charged(f64),
}

/// Text the server sent besides the results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerMessage {
    pub kind: MessageKind,
    pub text: String,
    /// The server's own number of an error, if the driver knows it.
    pub code: Option<u32>,
    /// The line of the query, starting at 1, if the driver knows it.
    pub line: Option<u32>,
}

impl ServerMessage {
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            kind: MessageKind::Info,
            text: text.into(),
            code: None,
            line: None,
        }
    }
}

/// For an error that did not end the query.
impl From<DriverError> for ServerMessage {
    fn from(error: DriverError) -> Self {
        Self {
            kind: MessageKind::Error,
            text: error.message,
            code: error.code,
            line: error.line,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageKind {
    Info,
    /// An error besides the one that is the result of the query.
    Error,
}

/// The query was cancelled, or nobody is listening any more. The driver stops
/// the query on the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interrupted;

impl From<Interrupted> for DriverError {
    fn from(_: Interrupted) -> Self {
        Self::cancelled()
    }
}

/// Takes the results of one query from a driver.
///
/// It applies the limits and builds the batches, so every driver behaves the
/// same. Its methods wait while the interface is behind, which in turn slows
/// down the server.
pub struct QueryOutput {
    sink: EventSink,
    batch: Batch,
    batch_due: Option<Instant>,
    row_limit: usize,
    value_limit: usize,
    size_limit: usize,
    rows: usize,
    /// About how much memory the delivered rows take.
    size: usize,
    batch_bytes: usize,
    /// One of the two limits was reached.
    is_full: bool,
    messages: usize,
    results: usize,
    only_result: Option<usize>,
    /// The current result is not wanted.
    skipping: bool,
}

enum Batch {
    Rows(Vec<Row>),
    Documents(Vec<Document>),
}

impl QueryOutput {
    pub(crate) fn new(sink: EventSink, query: &QueryRequest) -> Self {
        Self {
            sink,
            batch: Batch::Rows(Vec::new()),
            batch_due: None,
            row_limit: query.row_limit,
            value_limit: query.value_limit,
            size_limit: query.size_limit,
            rows: 0,
            size: 0,
            batch_bytes: 0,
            is_full: false,
            messages: 0,
            results: 0,
            only_result: query.only_result,
            skipping: false,
        }
    }

    pub async fn start_table(&mut self, columns: Vec<Column>) -> Result<(), Interrupted> {
        if !self.admit_result().await? {
            return Ok(());
        }
        self.batch = Batch::Rows(Vec::new());
        self.sink.query(QueryEvent::TableStarted(columns)).await
    }

    pub async fn start_documents(&mut self) -> Result<(), Interrupted> {
        if !self.admit_result().await? {
            return Ok(());
        }
        self.batch = Batch::Documents(Vec::new());
        self.sink.query(QueryEvent::DocumentsStarted).await
    }

    /// Adds a row to the table started last. Past the limit it is dropped.
    pub async fn row(&mut self, row: Row) -> Result<(), Interrupted> {
        let size = row.iter().map(Value::size).sum();
        if !self.admit(size).await? {
            return Ok(());
        }
        match &mut self.batch {
            Batch::Rows(rows) => rows.push(row),
            Batch::Documents(_) => self.batch = Batch::Rows(vec![row]),
        }
        self.added().await
    }

    /// Adds a document to the list started last. Past the limit it is dropped.
    pub async fn document(&mut self, document: Document) -> Result<(), Interrupted> {
        if !self.admit(document.size()).await? {
            return Ok(());
        }
        match &mut self.batch {
            Batch::Documents(documents) => documents.push(document),
            Batch::Rows(_) => self.batch = Batch::Documents(vec![document]),
        }
        self.added().await
    }

    pub async fn message(&mut self, message: ServerMessage) -> Result<(), Interrupted> {
        self.messages += 1;
        if self.messages > MESSAGE_LIMIT + 1 {
            return Ok(());
        }
        self.flush().await?;
        self.sink
            .query(if self.messages > MESSAGE_LIMIT {
                QueryEvent::MessageLimitReached
            } else {
                QueryEvent::Message(message)
            })
            .await
    }

    /// Reports what the query has cost so far, in request units.
    pub async fn charged(&mut self, units: f64) -> Result<(), Interrupted> {
        self.sink.query(QueryEvent::Charged(units)).await
    }

    /// The most rows of the whole query that are delivered.
    pub fn row_limit(&self) -> usize {
        self.row_limit
    }

    /// Whether further rows are dropped. A driver whose queries only read, and
    /// have one result, should stop the query then.
    pub fn row_limit_reached(&self) -> bool {
        self.is_full
    }

    /// The most bytes of one value to load. A driver should not even keep the rest in
    /// memory, and passes on a longer value as [`Value::Cut`].
    pub fn value_limit(&self) -> usize {
        self.value_limit
    }

    /// Waits until the current batch should be sent even though it is not full,
    /// so a slow query shows its first rows early. Drivers wait for this
    /// together with the next row and then call [`flush`](Self::flush). Without
    /// a batch it never completes. Dropping the future loses nothing.
    pub async fn batch_due(&self) {
        match self.batch_due {
            Some(due) => sleep_until(due).await,
            None => std::future::pending().await,
        }
    }

    /// Sends the current batch. Must run to its end: dropping the future can
    /// lose the batch.
    pub async fn flush(&mut self) -> Result<(), Interrupted> {
        self.batch_due = None;
        self.batch_bytes = 0;
        let event = match &mut self.batch {
            Batch::Rows(rows) if !rows.is_empty() => QueryEvent::Rows(mem::take(rows)),
            Batch::Documents(documents) if !documents.is_empty() => {
                QueryEvent::Documents(mem::take(documents))
            }
            _ => return Ok(()),
        };
        self.sink.query(event).await
    }

    /// Counts a result and reports the limit when the first one is over it.
    async fn admit_result(&mut self) -> Result<bool, Interrupted> {
        self.flush().await?;
        self.results += 1;
        if self.results == RESULT_LIMIT + 1 {
            self.sink.query(QueryEvent::ResultLimitReached).await?;
        }
        self.skipping = self.results > RESULT_LIMIT
            || self
                .only_result
                .is_some_and(|wanted| wanted + 1 != self.results);
        Ok(!self.skipping)
    }

    /// Counts a row and reports the limit when the first one is over it.
    async fn admit(&mut self, size: usize) -> Result<bool, Interrupted> {
        if self.is_full || self.skipping {
            return Ok(false);
        }
        let total = self.size.saturating_add(size);
        let reached = if self.rows == self.row_limit {
            QueryEvent::RowLimitReached(self.row_limit)
        } else if self.rows > 0 && total > self.size_limit {
            QueryEvent::SizeLimitReached(self.rows)
        } else {
            self.rows += 1;
            self.size = total;
            self.batch_bytes += size;
            return Ok(true);
        };
        self.is_full = true;
        self.flush().await?;
        self.sink.query(reached).await?;
        Ok(false)
    }

    async fn added(&mut self) -> Result<(), Interrupted> {
        let length = match &self.batch {
            Batch::Rows(rows) => rows.len(),
            Batch::Documents(documents) => documents.len(),
        };
        if length >= BATCH_SIZE || self.batch_bytes >= BATCH_BYTES {
            return self.flush().await;
        }
        self.batch_due
            .get_or_insert_with(|| Instant::now() + BATCH_DELAY);
        Ok(())
    }
}
