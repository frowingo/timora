//! Tests the PostgreSQL driver against a real server, through the same bridge the app
//! uses. They need Docker and are skipped without it.

// Clippy only recognises test functions, not the helpers in this file.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod cancel;
mod connect;
mod container;
mod dropped;
mod edit;
mod large;
mod objects;
#[path = "../shared/proxy.rs"]
mod proxy;

use std::{sync::Arc, time::Duration};

use container::server;
use timora_core::{
    Answer, Column, ConnectionOptions, DriverError, DriverRuntime, ErrorKind, EventKind, Events,
    QueryEvent, QueryRequest, RequestHandle, Row, ServerMessage, Session, Table, Value,
};
use timora_drivers::PostgreSql;
use tokio::time::timeout;

/// A connection and everything needed to use it.
struct Database {
    session: Session,
    events: Events,
    /// The database reported last.
    current: Option<String>,
    _runtime: DriverRuntime,
}

#[derive(Debug)]
struct Outcome {
    output: Vec<QueryEvent>,
    result: Result<Answer, DriverError>,
}

impl Database {
    async fn open(options: &ConnectionOptions) -> Result<Self, DriverError> {
        let runtime = DriverRuntime::new().unwrap();
        let (session, connect, events) = runtime.open(Arc::new(PostgreSql), options.clone());
        let mut database = Self {
            session,
            events,
            current: None,
            _runtime: runtime,
        };
        database.finish(&connect).await.result?;
        Ok(database)
    }

    async fn next(&mut self) -> Option<timora_core::Event> {
        timeout(Duration::from_secs(30), self.events.recv())
            .await
            .expect("no event within 30 seconds")
    }

    async fn finish(&mut self, request: &RequestHandle) -> Outcome {
        let mut output = Vec::new();
        loop {
            let event = self.next().await.expect("the session ended");
            assert_eq!(event.request, request.id());
            match event.kind {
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
        match self.rows(sql).await.as_slice() {
            [row] => match row.as_slice() {
                [Value::Int(number)] => *number,
                other => panic!("not a number: {other:?}"),
            },
            other => panic!("not one row: {other:?}"),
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

    fn error(&self) -> &DriverError {
        self.result.as_ref().expect_err("the request succeeded")
    }
}

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

fn table(schema: &str, name: &str) -> Table {
    Table {
        schema: Some(schema.into()),
        name: name.into(),
    }
}

/// What arrived, in order.
fn steps(outcome: &Outcome) -> Vec<String> {
    let steps = outcome.output.iter().filter_map(|event| match event {
        QueryEvent::Rows(rows) => Some(format!("{} rows", rows.len())),
        QueryEvent::Message(message) => Some(message.text.clone()),
        QueryEvent::RowLimitReached(limit) => Some(format!("limit {limit}")),
        _ => None,
    });
    steps.collect()
}

#[tokio::test]
async fn values_look_as_they_do_on_the_server() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database
        .rows(
            "CREATE TYPE pg_temp.mood AS ENUM ('sad', 'çok iyi');
             CREATE DOMAIN pg_temp.small AS int CHECK (value < 10);
             SET timezone TO 'Europe/Istanbul'",
        )
        .await;
    let decimal = |text: &str| Value::Decimal(text.into());
    let time = |text: &str| Value::DateTime(text.into());

    for (sql, type_name, value) in [
        ("true", "bool", Value::Bool(true)),
        ("(-2)::int2", "int2", Value::Int(-2)),
        ("NULL::int4", "int4", Value::Null),
        ("9223372036854775807", "int8", Value::Int(i64::MAX)),
        ("0.1::float4", "float4", Value::Float(0.1)),
        ("1e20::float8", "float8", Value::Float(1e20)),
        (
            "'-Infinity'::float8",
            "float8",
            Value::Float(f64::NEG_INFINITY),
        ),
        ("-0.50", "numeric", decimal("-0.50")),
        ("'NaN'::numeric", "numeric", text("NaN")),
        ("'çığ 🦀'", "text", text("çığ 🦀")),
        ("'a'::char(3)", "bpchar", text("a  ")),
        ("'\\x00ff'::bytea", "bytea", Value::Bytes(vec![0, 255])),
        (
            "'0E984725-C51C-4BF4-9960-E1C80E27ABA0'::uuid",
            "uuid",
            Value::Id("0e984725-c51c-4bf4-9960-e1c80e27aba0".into()),
        ),
        ("'2024-02-29'::date", "date", time("2024-02-29")),
        ("'infinity'::date", "date", time("infinity")),
        ("'23:59:59.123456'::time", "time", time("23:59:59.123456")),
        (
            "'2024-02-29 10:00'::timestamp",
            "timestamp",
            time("2024-02-29 10:00:00"),
        ),
        (
            "'2024-02-29 10:00Z'::timestamptz",
            "timestamptz",
            time("2024-02-29 13:00:00+03"),
        ),
        (
            "'1 day 02:00'::interval",
            "interval",
            text("1 day 02:00:00"),
        ),
        ("'{\"a\": 1}'::jsonb", "jsonb", text("{\"a\": 1}")),
        ("ARRAY[1, NULL]", "int4[]", text("{1,NULL}")),
        ("'çok iyi'::pg_temp.mood", "mood", text("çok iyi")),
        // The server says only what a domain is based on.
        ("5::pg_temp.small", "int4", Value::Int(5)),
        // These cannot be sent in the binary form.
        ("'=r/postgres'::aclitem", "aclitem", text("=r/postgres")),
        ("ROW(1, 'a')", "record", text("(1,a)")),
    ] {
        let outcome = database.run(&format!("SELECT {sql} AS v")).await;
        let expected = QueryEvent::TableStarted(vec![Column {
            name: "v".into(),
            type_name: type_name.into(),
        }]);
        assert_eq!(
            outcome.output.first(),
            Some(&expected),
            "{sql}: {outcome:?}"
        );
        assert_eq!(outcome.rows(), [[value]], "{sql}");
    }
}

/// Other settings of the server would make values unreadable.
#[tokio::test]
async fn the_settings_of_a_user_do_not_change_how_values_are_read() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database
        .rows(
            "CREATE ROLE odd LOGIN PASSWORD 'not-a-real-one' SUPERUSER;
             ALTER ROLE odd SET datestyle TO 'SQL, DMY';
             ALTER ROLE odd SET bytea_output TO 'escape';
             ALTER ROLE odd SET extra_float_digits TO -5",
        )
        .await;
    let mut options = server.clone();
    options.user = "odd".into();
    options.password = "not-a-real-one".into();
    let mut database = Database::open(&options).await.unwrap();
    // There is no database with the name of the user.
    assert_eq!(database.current.as_deref(), Some("postgres"));
    let rows = database
        .rows("SELECT '2024-02-29'::date, '\\x00'::bytea, 0.1::float8 + 0.2::float8")
        .await;
    assert_eq!(
        rows,
        [[
            Value::DateTime("2024-02-29".into()),
            Value::Bytes(vec![0]),
            Value::Float(0.1 + 0.2)
        ]]
    );
}

#[tokio::test]
async fn statements_run_one_after_another_and_say_what_they_did() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    let outcome = database
        .run(
            "CREATE TEMP TABLE kept (id int);
             INSERT INTO kept SELECT generate_series(1, 1234);
             UPDATE kept SET id = 0 WHERE id = 1;
             WITH gone AS (SELECT 2 AS id) DELETE FROM kept USING gone WHERE kept.id = gone.id;
             INSERT INTO kept VALUES (7), (8) RETURNING id;
             MERGE INTO kept USING (VALUES (0)) v (id) ON v.id = kept.id
             WHEN MATCHED THEN DELETE;
             SELECT 1 WHERE false;
             -- Not allowed inside of a transaction.
             CREATE DATABASE made_by_a_script",
        )
        .await;

    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(
        steps(&outcome),
        [
            "1,234 rows inserted",
            "1 row updated",
            "1 row deleted",
            "2 rows",
            "2 rows inserted",
            "1 row changed",
        ]
    );
}

#[tokio::test]
async fn messages_and_rows_keep_their_order() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database
        .rows(
            "CREATE FUNCTION pg_temp.say(n int) RETURNS int LANGUAGE plpgsql AS $$
             BEGIN RAISE NOTICE 'at %', n; RETURN n; END $$",
        )
        .await;

    let outcome = database
        .run(
            "SELECT pg_temp.say(n) FROM generate_series(1, 3) n;
             DO $$ BEGIN RAISE WARNING 'careful' USING HINT = 'Look.'; END $$",
        )
        .await;

    // Each row arrives after its own message. A message sends the rows before it.
    assert_eq!(
        steps(&outcome),
        [
            "at 1",
            "1 rows",
            "at 2",
            "1 rows",
            "at 3",
            "1 rows",
            "Warning: careful. Look.",
        ]
    );
}

#[tokio::test]
async fn messages_arrive_while_the_query_is_running() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let request = database.session.run_query(QueryRequest::new(
        "DO $$ BEGIN RAISE NOTICE 'working'; PERFORM pg_sleep(60); END $$",
    ));
    let event = database.next().await.unwrap();
    assert_eq!(event.request, request.id());
    let message = ServerMessage::info("working");
    assert_eq!(event.kind, EventKind::Query(QueryEvent::Message(message)));
}

#[tokio::test]
async fn the_first_error_ends_the_script_and_has_a_line() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    let outcome = database
        .run("CREATE TEMP TABLE before (id int);\n\nSELECT 'ğ',\n  missing;\nSELECT 2")
        .await;

    assert!(outcome.rows().is_empty());
    let error = outcome.error();
    assert_eq!(error.kind, ErrorKind::Server);
    assert_eq!(error.message, "column \"missing\" does not exist");
    assert_eq!(error.line, Some(4));
    // What ran before it stays, and the session goes on.
    assert_eq!(database.number("SELECT count(*) FROM before").await, 0);

    // An error while the rows arrive.
    let outcome = database
        .run("SELECT 1 / (3 - n) FROM generate_series(1, 5) n")
        .await;
    assert_eq!(outcome.rows().len(), 2);
    assert_eq!(outcome.error().message, "division by zero");

    for (sql, kind, message) in [
        (
            "COPY before FROM STDIN",
            ErrorKind::Unsupported,
            "COPY with",
        ),
        ("SELECT '\0'", ErrorKind::Server, "code 0"),
        ("SELECT $1::int", ErrorKind::Server, "parameter"),
        (
            "INSERT INTO before VALUES ('x')",
            ErrorKind::Server,
            "invalid input",
        ),
    ] {
        let outcome = database.run(sql).await;
        let error = outcome.error();
        assert_eq!(error.kind, kind, "{sql}");
        assert!(error.message.contains(message), "{sql}: {error}");
    }
    assert_eq!(database.number("SELECT 3").await, 3);
}

#[tokio::test]
async fn a_transaction_lasts_until_the_user_ends_it() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database.rows("CREATE TEMP TABLE kept (id int)").await;
    database.rows("BEGIN; INSERT INTO kept VALUES (1)").await;
    assert_eq!(database.number("SELECT count(*) FROM kept").await, 1);

    let outcome = database.run("SELECT 1 / 0").await;
    assert_eq!(outcome.error().kind, ErrorKind::Server);
    let outcome = database.run("SELECT 1").await;
    assert!(outcome.error().message.contains("transaction is aborted"));

    database.rows("ROLLBACK").await;
    assert_eq!(database.number("SELECT count(*) FROM kept").await, 0);
}

#[tokio::test]
async fn statements_after_the_row_limit_still_run() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let outcome = database
        .run(
            "CREATE TEMP TABLE done (id int); SELECT generate_series(1, 50000);
             INSERT INTO done VALUES (1); SELECT 5",
        )
        .await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(outcome.rows().len(), 1_000);
    assert_eq!(
        steps(&outcome).last().map(String::as_str),
        Some("1 row inserted")
    );
    assert_eq!(database.number("SELECT count(*) FROM done").await, 1);
}

#[tokio::test]
async fn one_result_can_be_read_completely() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let query = "SELECT 'other'; SELECT generate_series(1, 50000); SELECT 'last'";
    let request = QueryRequest::complete(query, 1, Some("postgres".into()));
    let request = database.session.run_query(request);
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    let rows = outcome.rows();
    assert!(
        rows.into_iter()
            .eq((1..=50_000).map(|id| vec![Value::Int(id)]))
    );
}
