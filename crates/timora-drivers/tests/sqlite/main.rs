//! Tests the SQLite driver with real files, through the same bridge the app uses.

// Clippy only recognises test functions, not the helpers in this file.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod edit;
mod large;
mod objects;

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use tempfile::TempDir;
use timora_core::{
    Answer, Column, ConnectionOptions, DriverError, DriverRuntime, ErrorKind, EventKind, Events,
    QueryEvent, QueryRequest, RequestHandle, Row, ServerMessage, Session, Value,
};
use timora_drivers::Sqlite;
use tokio::time::timeout;

/// A file with an open connection.
struct Database {
    session: Session,
    events: Events,
    current: Option<String>,
    runtime: DriverRuntime,
    folder: Arc<TempDir>,
}

#[derive(Debug)]
struct Outcome {
    output: Vec<QueryEvent>,
    result: Result<Answer, DriverError>,
}

fn options(path: &Path) -> ConnectionOptions {
    ConnectionOptions {
        host: path.to_str().unwrap().into(),
        port: 0,
        database: None,
        user: String::new(),
        password: String::new().into(),
        trust_server_certificate: false,
        mongodb: Default::default(),
    }
}

impl Database {
    /// A new file, in which the script has run.
    async fn with(script: &str) -> Self {
        let folder = Arc::new(tempfile::tempdir().unwrap());
        // An empty file is an empty database.
        std::fs::write(folder.path().join("a.db"), "").unwrap();
        let mut database = Self::open(folder).await;
        let made = database.run(script).await;
        assert_eq!(made.result, Ok(Answer::QueryDone));
        database
    }

    async fn open(folder: Arc<TempDir>) -> Self {
        let runtime = DriverRuntime::new().unwrap();
        let options = options(&folder.path().join("a.db"));
        let (session, connect, events) = runtime.open(Arc::new(Sqlite), options);
        let mut database = Self {
            session,
            events,
            current: None,
            runtime,
            folder,
        };
        database.finish(&connect).await.result.unwrap();
        database
    }

    /// Another connection to the same file.
    async fn another(&self) -> Self {
        Self::open(Arc::clone(&self.folder)).await
    }

    async fn next(&mut self) -> EventKind {
        let event = timeout(Duration::from_secs(30), self.events.recv());
        let event = event.await.expect("no event within 30 seconds");
        event.expect("the session ended").kind
    }

    async fn finish(&mut self, request: &RequestHandle) -> Outcome {
        let _ = request;
        let mut output = Vec::new();
        loop {
            match self.next().await {
                EventKind::Query(event) => output.push(event),
                EventKind::DatabaseChanged(name) => self.current = Some(name),
                EventKind::Finished(result) => return Outcome { output, result },
            }
        }
    }

    async fn run(&mut self, sql: &str) -> Outcome {
        let request = self.session.run_query(QueryRequest::new(sql));
        self.finish(&request).await
    }

    /// Runs a query that must succeed.
    async fn rows(&mut self, sql: &str) -> Vec<Row> {
        let outcome = self.run(sql).await;
        assert_eq!(outcome.result, Ok(Answer::QueryDone), "{sql}");
        outcome.rows()
    }

    /// Runs a query that must return one number.
    async fn number(&mut self, sql: &str) -> i64 {
        match self.rows(sql).await.concat().as_slice() {
            [Value::Int(number)] => *number,
            other => panic!("not a number: {other:?}"),
        }
    }
}

impl Outcome {
    fn rows(&self) -> Vec<Row> {
        let batches = self.output.iter().filter_map(|event| match event {
            QueryEvent::Rows(rows) => Some(rows.clone()),
            _ => None,
        });
        batches.flatten().collect()
    }

    fn messages(&self) -> Vec<&str> {
        let messages = self.output.iter().filter_map(|event| match event {
            QueryEvent::Message(ServerMessage { text, .. }) => Some(text.as_str()),
            _ => None,
        });
        messages.collect()
    }

    fn error(&self) -> &DriverError {
        self.result.as_ref().expect_err("the request succeeded")
    }
}

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

/// Counts until it is stopped.
const ENDLESS: &str =
    "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT count(*) FROM n";

#[tokio::test]
async fn a_file_that_is_no_database_says_why() {
    let folder = tempfile::tempdir().unwrap();
    let at = |name: &str| folder.path().join(name);
    std::fs::write(
        at("text.db"),
        "only text, but long enough to have a header ".repeat(9),
    )
    .unwrap();
    let runtime = DriverRuntime::new().unwrap();
    for (name, expected) in [
        ("missing.db", "There is no file"),
        ("", "is a folder"),
        ("text.db", "is not a SQLite database"),
    ] {
        let (_session, _connect, mut events) = runtime.open(Arc::new(Sqlite), options(&at(name)));
        let Some(EventKind::Finished(Err(error))) = events.recv().await.map(|event| event.kind)
        else {
            panic!("{name} was opened")
        };
        assert_eq!(error.kind, ErrorKind::File);
        assert!(error.message.contains(expected), "{error}");
    }
    assert!(!at("missing.db").exists(), "nothing is created");
}

#[tokio::test]
async fn a_script_runs_one_statement_after_the_other() {
    let mut database = Database::with("").await;
    assert_eq!(database.current.as_deref(), Some("main"));
    let script = "-- a comment; with a semicolon
CREATE TABLE a (id INTEGER PRIMARY KEY, name VARCHAR(20), price, data BLOB);;
CREATE TRIGGER t AFTER DELETE ON a BEGIN SELECT 1; SELECT 2; END;
INSERT INTO a VALUES (1, 'ğ', 1.5, x'00FF'), (2, NULL, 'text', NULL);
WITH b AS (SELECT 1 AS id) UPDATE a SET price = 2 WHERE id IN (SELECT id FROM b);
SELECT *, 1 + 1 AS two FROM a ORDER BY id;
DELETE FROM a WHERE id = 1 RETURNING id;
REPLACE INTO a (id) VALUES (3);
SELECT 'last'";
    let outcome = database.run(script).await;

    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(
        outcome.messages(),
        [
            "2 rows inserted",
            "1 row updated",
            "1 row deleted",
            "1 row inserted"
        ]
    );
    assert_eq!(
        outcome.rows(),
        [
            vec![
                Value::Int(1),
                text("ğ"),
                Value::Int(2),
                Value::Bytes(vec![0, 255]),
                Value::Int(2)
            ],
            vec![
                Value::Int(2),
                Value::Null,
                text("text"),
                Value::Null,
                Value::Int(2)
            ],
            vec![Value::Int(1)],
            vec![text("last")],
        ]
    );
    let started = outcome.output.iter().find_map(|event| match event {
        QueryEvent::TableStarted(columns) => Some(columns.as_slice()),
        _ => None,
    });
    let column = |name: &str, type_name: &str| Column {
        name: name.into(),
        type_name: type_name.into(),
    };
    assert_eq!(
        started.unwrap(),
        [
            column("id", "INTEGER"),
            column("name", "VARCHAR(20)"),
            column("price", ""),
            column("data", "BLOB"),
            column("two", ""),
        ]
    );
}

#[tokio::test]
async fn an_error_names_its_line_and_ends_the_script() {
    let mut database = Database::with("CREATE TABLE a (id INTEGER PRIMARY KEY, b NOT NULL)").await;
    for (script, line, message) in [
        ("SELECT 1;\n\nSELECT 2,\n  FROM a", 4, "syntax error"),
        ("SELECT 1;\nSELECT *\nFROM missing", 2, "no such table"),
        (
            "INSERT INTO a VALUES (1, 1);\n-- again\n\nINSERT INTO a\nVALUES (2, NULL); SELECT 1",
            4,
            "NOT NULL constraint failed: a.b",
        ),
        ("SELECT 1;\nSELECT :id", 2, "parameter"),
    ] {
        let outcome = database.run(script).await;
        let error = outcome.error();
        assert_eq!(error.kind, ErrorKind::Server);
        assert_eq!(error.line, Some(line), "{error}");
        assert!(error.message.contains(message), "{error}");
    }
    let outcome = database.run("SELECT 1\0; SELECT 2").await;
    assert!(outcome.error().message.contains("NUL"));
    // What came before the error stays.
    assert_eq!(database.number("SELECT count(*) FROM a").await, 1);
}

#[tokio::test]
async fn a_running_query_can_be_cancelled_and_the_session_stays() {
    let mut database = Database::with("CREATE TEMP TABLE kept (id)").await;
    let endless_rows = ENDLESS.replace("count(*)", "i");
    for query in [
        ENDLESS,
        &endless_rows,
        &format!("INSERT INTO kept {endless_rows}"),
    ] {
        // Reads on without a limit, so that it does not stop by itself.
        let request = QueryRequest::complete(query, 0, None);
        let request = database.session.run_query(request);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let started = Instant::now();
        request.cancel();
        let outcome = database.finish(&request).await;
        assert_eq!(outcome.error().kind, ErrorKind::Cancelled, "{query}");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(database.number("SELECT count(*) FROM kept").await, 0);
    }

    // The server would keep an open transaction. SQLite does not.
    database.run("BEGIN; INSERT INTO kept VALUES (1)").await;
    let request = format!("INSERT INTO kept {endless_rows}");
    let request = database.session.run_query(QueryRequest::new(request));
    tokio::time::sleep(Duration::from_millis(300)).await;
    request.cancel();
    database.finish(&request).await;
    assert_eq!(database.number("SELECT count(*) FROM kept").await, 0);
}

#[tokio::test]
async fn the_row_limit_ends_a_query_but_not_a_change() {
    let mut database = Database::with("CREATE TABLE a (id)").await;
    let endless_rows = ENDLESS.replace("count(*)", "i");
    let outcome = database
        .run(&format!(
            "{endless_rows}; INSERT INTO a SELECT value FROM json_each('[1,2,3]')"
        ))
        .await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(outcome.rows().len(), 1_000);
    assert!(outcome.output.contains(&QueryEvent::RowLimitReached(1_000)));
    assert_eq!(outcome.messages(), ["3 rows inserted"]);

    let many = "INSERT INTO a WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n \
                LIMIT 50000) SELECT i FROM n RETURNING id";
    let outcome = database.run(many).await;
    assert_eq!(outcome.rows().len(), 1_000);
    assert_eq!(database.number("SELECT count(*) FROM a").await, 50_003);

    // One of several results, completely.
    let query = "SELECT 1; SELECT id FROM a; SELECT 2";
    let request = QueryRequest::complete(query, 1, Some("main".into()));
    let request = database.session.run_query(request);
    assert_eq!(database.finish(&request).await.rows().len(), 50_003);
}

#[tokio::test]
async fn a_locked_database_is_an_error_and_waiting_can_be_cancelled() {
    let mut database = Database::with("CREATE TABLE a (id)").await;
    let mut other = database.another().await;
    other.run("BEGIN IMMEDIATE").await;

    let insert = || QueryRequest::new("INSERT INTO a VALUES (1)");
    let request = database.session.run_query(insert());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = Instant::now();
    request.cancel();
    assert_eq!(
        database.finish(&request).await.error().kind,
        ErrorKind::Cancelled
    );
    assert!(started.elapsed() < Duration::from_secs(2));

    let request = database.session.run_query(insert());
    let outcome = database.finish(&request).await;
    assert!(outcome.error().message.contains("is using the database"));

    let request = database.session.run_query(insert());
    other.run("COMMIT").await;
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.messages(), ["1 row inserted"]);
}

#[tokio::test]
async fn closing_a_session_undoes_its_transaction() {
    let mut database = Database::with("CREATE TABLE a (id)").await;
    let mut other = database.another().await;
    other.run("BEGIN; INSERT INTO a VALUES (1)").await;
    let Database {
        session,
        mut events,
        runtime,
        ..
    } = other;
    drop(session);
    while events.recv().await.is_some() {}
    // Waits for the lock if it is not gone yet.
    let outcome = database.run("INSERT INTO a VALUES (2)").await;
    assert_eq!(outcome.messages(), ["1 row inserted"]);
    assert_eq!(database.number("SELECT count(*) FROM a").await, 1);
    drop(runtime);
}
