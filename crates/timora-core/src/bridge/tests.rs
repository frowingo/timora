use std::{sync::Mutex, time::Duration};

use async_trait::async_trait;
use tokio::time::timeout;

use super::*;
use crate::{
    Capabilities, Column, DatabaseKind, Document, MESSAGE_LIMIT, QueryLanguage, RESULT_LIMIT,
    ServerMessage, Value,
};

/// A database without schemas or estimates. The query text picks what it does.
#[derive(Default)]
struct FakeDriver {
    refuse: bool,
    /// Rows or documents the driver has produced.
    produced: Arc<AtomicU64>,
    /// Queries that were told to stop.
    stopped: Arc<Mutex<Vec<String>>>,
}

struct FakeConnection {
    open: bool,
    database: String,
    produced: Arc<AtomicU64>,
    stopped: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Driver for FakeDriver {
    fn kind(&self) -> DatabaseKind {
        DatabaseKind::MongoDb
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            default_schema: None,
            estimated_row_counts: false,
            query_language: QueryLanguage::MongoDb,
            queries_one_table: false,
            edits_rows: true,
            charges_for_queries: false,
        }
    }

    async fn connect(&self, _: &ConnectionOptions) -> Result<Box<dyn Connection>, DriverError> {
        if self.refuse {
            return Err(DriverError::new(ErrorKind::Connect, "refused"));
        }
        Ok(Box::new(FakeConnection {
            open: true,
            database: "main".into(),
            produced: Arc::clone(&self.produced),
            stopped: Arc::clone(&self.stopped),
        }))
    }
}

#[async_trait]
impl Connection for FakeConnection {
    fn is_open(&self) -> bool {
        self.open
    }

    fn current_database(&self) -> Option<&str> {
        Some(&self.database)
    }

    async fn use_database(&mut self, name: &str, _: &CancellationToken) -> Result<(), DriverError> {
        self.database = name.into();
        Ok(())
    }

    async fn list_databases(&mut self, _: &CancellationToken) -> Result<Vec<String>, DriverError> {
        Ok(vec!["main".into()])
    }

    async fn list_tables(
        &mut self,
        _: &str,
        _: &CancellationToken,
    ) -> Result<Vec<Table>, DriverError> {
        Ok(Vec::new())
    }

    async fn run_query(
        &mut self,
        text: &str,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        match text.split_once(' ') {
            Some(("rows", count)) => {
                output.start_table(vec![column()]).await?;
                for index in 0..count.parse().unwrap() {
                    output.row(vec![Value::Int(index)]).await?;
                    self.produced.fetch_add(1, Ordering::Relaxed);
                }
                Ok(())
            }
            Some(("tables", count)) => {
                for index in 0..count.parse().unwrap() {
                    output.start_table(vec![column()]).await?;
                    output.row(vec![Value::Int(index)]).await?;
                }
                Ok(())
            }
            // Rows of one value, with this many bytes each.
            Some(("large", size)) => {
                output.start_table(vec![column()]).await?;
                while !output.row_limit_reached() {
                    let text = "x".repeat(size.parse().unwrap());
                    output.row(vec![Value::Text(text)]).await?;
                    self.produced.fetch_add(1, Ordering::Relaxed);
                }
                Ok(())
            }
            Some(("use", name)) => {
                self.database = name.into();
                Ok(())
            }
            Some(("documents", count)) => {
                output.start_documents().await?;
                for index in 0..count.parse().unwrap() {
                    let fields = vec![("_id".into(), Value::Int(index))];
                    output.document(Document { fields }).await?;
                }
                Ok(())
            }
            Some(("messages", count)) => {
                for index in 0..count.parse::<usize>().unwrap() {
                    output
                        .message(ServerMessage::info(index.to_string()))
                        .await?;
                }
                Ok(())
            }
            _ => match text {
                // Let the test send another request before the session ends.
                "panic" | "lose connection" => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    assert_ne!(text, "panic", "expected by the test");
                    self.open = false;
                    Err(DriverError::connection_lost())
                }
                "row then wait" => {
                    output.start_table(vec![column()]).await?;
                    output.row(vec![Value::Int(1)]).await?;
                    output.batch_due().await;
                    output.flush().await?;
                    cancel.cancelled().await;
                    self.stopped.lock().unwrap().push(text.into());
                    Err(DriverError::cancelled())
                }
                "row then fail" => {
                    output.start_table(vec![column()]).await?;
                    output.row(vec![Value::Int(1)]).await?;
                    Err(DriverError::new(ErrorKind::Server, "failed"))
                }
                other => unreachable!("unknown query {other}"),
            },
        }
    }
}

fn column() -> Column {
    Column {
        name: "id".into(),
        type_name: "int".into(),
    }
}

fn options() -> ConnectionOptions {
    ConnectionOptions {
        host: "fake".into(),
        port: 1,
        database: None,
        user: String::new(),
        password: String::new().into(),
        trust_server_certificate: false,
        mongodb: Default::default(),
    }
}

async fn next(events: &mut Events) -> Option<Event> {
    timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("no event in time")
}

/// The output and the result of a request, which must be the next to finish.
async fn finish(
    events: &mut Events,
    request: &RequestHandle,
) -> (Vec<QueryEvent>, Result<Answer, DriverError>) {
    let mut output = Vec::new();
    loop {
        let event = next(events).await.expect("the session ended");
        assert_eq!(event.request, request.id());
        match event.kind {
            EventKind::Query(event) => output.push(event),
            EventKind::DatabaseChanged(_) => {}
            EventKind::Finished(result) => return (output, result),
        }
    }
}

async fn open(runtime: &DriverRuntime, driver: FakeDriver) -> (Session, Events) {
    let (session, connect, mut events) = runtime.open(Arc::new(driver), options());
    let (_, result) = finish(&mut events, &connect).await;
    assert_eq!(result, Ok(Answer::Connected(Reach::Server)));
    (session, events)
}

fn kind(result: Result<Answer, DriverError>) -> ErrorKind {
    result.expect_err("the request succeeded").kind
}

#[tokio::test]
async fn rows_arrive_in_batches_and_stop_at_the_limit() {
    let runtime = DriverRuntime::new().unwrap();
    let (session, mut events) = open(&runtime, FakeDriver::default()).await;

    let request = session.run_query(QueryRequest::new("rows 1500"));
    let (output, result) = finish(&mut events, &request).await;

    assert_eq!(result, Ok(Answer::QueryDone));
    let batches: Vec<_> = output
        .iter()
        .filter_map(|event| match event {
            QueryEvent::Rows(rows) => Some(rows.len()),
            _ => None,
        })
        .collect();
    assert!(batches.len() > 1, "all rows came at once");
    assert_eq!(batches.iter().sum::<usize>(), 1_000);
    assert_eq!(output.last(), Some(&QueryEvent::RowLimitReached(1_000)));
}

#[tokio::test]
async fn a_result_of_exactly_the_limit_is_complete() {
    let runtime = DriverRuntime::new().unwrap();
    let (session, mut events) = open(&runtime, FakeDriver::default()).await;

    let request = session.run_query(QueryRequest::new("rows 1000"));
    let (output, _) = finish(&mut events, &request).await;

    assert!(!output.contains(&QueryEvent::RowLimitReached(1_000)));
}

/// The number of rows says little about how much memory they take.
#[tokio::test]
async fn rows_stop_at_the_size_limit_and_large_ones_come_in_small_batches() {
    let runtime = DriverRuntime::new().unwrap();
    let (session, mut events) = open(&runtime, FakeDriver::default()).await;

    let mut query = QueryRequest::new("large 1000000");
    query.size_limit = 20_500_000;
    let request = session.run_query(query);
    let (output, _) = finish(&mut events, &request).await;

    let batches = output.iter().filter_map(|event| match event {
        QueryEvent::Rows(rows) => Some(rows.len()),
        _ => None,
    });
    let batches: Vec<_> = batches.collect();
    assert_eq!(batches.iter().sum::<usize>(), 20);
    assert!(batches.iter().all(|rows| *rows <= 5), "{batches:?}");
    assert_eq!(output.last(), Some(&QueryEvent::SizeLimitReached(20)));

    // One row alone is always shown.
    let mut query = QueryRequest::new("large 1000");
    query.size_limit = 1;
    let request = session.run_query(query);
    let (output, _) = finish(&mut events, &request).await;
    assert_eq!(output.last(), Some(&QueryEvent::SizeLimitReached(1)));
}

#[tokio::test]
async fn documents_are_not_turned_into_rows() {
    let runtime = DriverRuntime::new().unwrap();
    let (session, mut events) = open(&runtime, FakeDriver::default()).await;

    let mut query = QueryRequest::new("documents 3");
    query.row_limit = 2;
    let request = session.run_query(query);
    let (output, _) = finish(&mut events, &request).await;

    assert_eq!(output[0], QueryEvent::DocumentsStarted);
    assert!(matches!(&output[1], QueryEvent::Documents(documents) if documents.len() == 2));
    assert_eq!(output[2], QueryEvent::RowLimitReached(2));
}

#[tokio::test]
async fn endless_messages_are_cut_off() {
    let runtime = DriverRuntime::new().unwrap();
    let (session, mut events) = open(&runtime, FakeDriver::default()).await;

    let request = session.run_query(QueryRequest::new("messages 5000"));
    let (output, _) = finish(&mut events, &request).await;

    assert_eq!(output.len(), MESSAGE_LIMIT + 1);
    assert_eq!(output.last(), Some(&QueryEvent::MessageLimitReached));
}

#[tokio::test]
async fn endless_results_are_cut_off() {
    let runtime = DriverRuntime::new().unwrap();
    let (session, mut events) = open(&runtime, FakeDriver::default()).await;

    let request = session.run_query(QueryRequest::new("tables 500"));
    let (output, _) = finish(&mut events, &request).await;

    let count = |wanted: fn(&QueryEvent) -> bool| output.iter().filter(|e| wanted(e)).count();
    assert_eq!(
        count(|event| matches!(event, QueryEvent::TableStarted(_))),
        RESULT_LIMIT
    );
    assert_eq!(
        count(|event| matches!(event, QueryEvent::Rows(_))),
        RESULT_LIMIT
    );
    assert_eq!(output.last(), Some(&QueryEvent::ResultLimitReached));
}

#[tokio::test]
async fn a_change_of_the_database_is_reported_once() {
    let runtime = DriverRuntime::new().unwrap();
    let (session, connect, mut events) = runtime.open(Arc::new(FakeDriver::default()), options());
    let requests = [
        connect,
        session.run_query(QueryRequest::new("rows 1")),
        session.run_query(QueryRequest::new("use other")),
        session.use_database("third"),
        session.list_databases(),
    ];

    let mut changes = Vec::new();
    while let Some(event) = next(&mut events).await {
        match event.kind {
            EventKind::DatabaseChanged(name) => changes.push((event.request, name)),
            EventKind::Finished(_) if event.request == requests[4].id() => break,
            _ => {}
        }
    }

    assert_eq!(
        changes,
        [
            (requests[0].id(), "main".to_owned()),
            (requests[2].id(), "other".to_owned()),
            (requests[3].id(), "third".to_owned()),
        ]
    );
}

#[tokio::test]
async fn a_driver_waits_while_nobody_reads() {
    let runtime = DriverRuntime::new().unwrap();
    let driver = FakeDriver::default();
    let produced = Arc::clone(&driver.produced);
    let (session, mut events) = open(&runtime, driver).await;

    let mut query = QueryRequest::new("rows 100000");
    query.row_limit = usize::MAX;
    let request = session.run_query(query);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let paused_at = produced.load(Ordering::Relaxed);
    assert!(paused_at < 5_000, "{paused_at} rows were produced");

    let (_, result) = finish(&mut events, &request).await;
    assert_eq!(result, Ok(Answer::QueryDone));
    assert_eq!(produced.load(Ordering::Relaxed), 100_000);
}

#[tokio::test]
async fn cancelling_works_while_the_queue_is_full() {
    let runtime = DriverRuntime::new().unwrap();
    let driver = FakeDriver::default();
    let produced = Arc::clone(&driver.produced);
    let (session, mut events) = open(&runtime, driver).await;

    let mut query = QueryRequest::new("rows 100000");
    query.row_limit = usize::MAX;
    let request = session.run_query(query);
    tokio::time::sleep(Duration::from_millis(100)).await;
    request.cancel();

    let (_, result) = finish(&mut events, &request).await;
    assert_eq!(kind(result), ErrorKind::Cancelled);
    assert!(produced.load(Ordering::Relaxed) < 5_000);
}

#[tokio::test]
async fn a_slow_query_shows_its_first_row_and_can_be_cancelled() {
    let runtime = DriverRuntime::new().unwrap();
    let driver = FakeDriver::default();
    let stopped = Arc::clone(&driver.stopped);
    let (session, mut events) = open(&runtime, driver).await;

    let request = session.run_query(QueryRequest::new("row then wait"));
    next(&mut events).await;
    let rows = next(&mut events).await.unwrap().kind;
    let first = QueryEvent::Rows(vec![vec![Value::Int(1)]]);
    assert_eq!(rows, EventKind::Query(first));

    request.cancel();
    let (_, result) = finish(&mut events, &request).await;
    assert_eq!(kind(result), ErrorKind::Cancelled);
    assert_eq!(*stopped.lock().unwrap(), ["row then wait"]);
}

#[tokio::test]
async fn late_answers_of_a_dropped_request_are_not_delivered() {
    let runtime = DriverRuntime::new().unwrap();
    let driver = FakeDriver::default();
    let stopped = Arc::clone(&driver.stopped);
    let (session, mut events) = open(&runtime, driver).await;

    let old = session.run_query(QueryRequest::new("row then wait"));
    // Its first events are now waiting in the queue.
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(old);

    let new = session.list_databases();
    // `finish` fails on an event of any other request.
    let (_, result) = finish(&mut events, &new).await;
    assert_eq!(result, Ok(Answer::Databases(vec!["main".into()])));
    assert_eq!(*stopped.lock().unwrap(), ["row then wait"]);
}

#[tokio::test]
async fn rows_before_an_error_are_delivered() {
    let runtime = DriverRuntime::new().unwrap();
    let (session, mut events) = open(&runtime, FakeDriver::default()).await;

    let request = session.run_query(QueryRequest::new("row then fail"));
    let (output, result) = finish(&mut events, &request).await;

    assert_eq!(
        output.last(),
        Some(&QueryEvent::Rows(vec![vec![Value::Int(1)]]))
    );
    assert_eq!(kind(result), ErrorKind::Server);
}

#[tokio::test]
async fn unsupported_requests_say_so_and_keep_the_session() {
    let runtime = DriverRuntime::new().unwrap();
    let (session, mut events) = open(&runtime, FakeDriver::default()).await;

    let request = session.estimate_row_counts("main");
    let (_, result) = finish(&mut events, &request).await;
    assert_eq!(kind(result), ErrorKind::Unsupported);

    let request = session.list_databases();
    assert!(finish(&mut events, &request).await.1.is_ok());
}

#[tokio::test]
async fn a_panic_or_lost_connection_ends_only_its_session() {
    let runtime = DriverRuntime::new().unwrap();
    let (other, mut other_events) = open(&runtime, FakeDriver::default()).await;

    for (query, expected) in [
        ("panic", ErrorKind::Internal),
        ("lose connection", ErrorKind::ConnectionLost),
    ] {
        let (session, mut events) = open(&runtime, FakeDriver::default()).await;
        let failing = session.run_query(QueryRequest::new(query));
        let waiting = session.list_databases();

        assert_eq!(kind(finish(&mut events, &failing).await.1), expected);
        let (_, result) = finish(&mut events, &waiting).await;
        assert_eq!(kind(result), ErrorKind::ConnectionLost);
        assert_eq!(next(&mut events).await, None);
    }

    let request = other.list_databases();
    assert!(finish(&mut other_events, &request).await.1.is_ok());
}

#[tokio::test]
async fn a_refused_connection_is_an_error_and_ends_the_session() {
    let runtime = DriverRuntime::new().unwrap();
    let driver = FakeDriver {
        refuse: true,
        ..FakeDriver::default()
    };
    let (_session, connect, mut events) = runtime.open(Arc::new(driver), options());

    assert_eq!(
        kind(finish(&mut events, &connect).await.1),
        ErrorKind::Connect
    );
    assert_eq!(next(&mut events).await, None);
}

#[tokio::test]
async fn dropping_the_session_stops_its_query() {
    let runtime = DriverRuntime::new().unwrap();
    let driver = FakeDriver::default();
    let stopped = Arc::clone(&driver.stopped);
    let (session, mut events) = open(&runtime, driver).await;

    let _request = session.run_query(QueryRequest::new("row then wait"));
    next(&mut events).await;
    next(&mut events).await;
    drop(session);

    while next(&mut events).await.is_some() {}
    assert_eq!(*stopped.lock().unwrap(), ["row then wait"]);
}
