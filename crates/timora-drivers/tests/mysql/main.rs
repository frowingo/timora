//! Tests the MySQL driver against a real server, through the same bridge the app uses. They
//! need Docker and are skipped without it.

// Clippy only recognises test functions, not the helpers in this file.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod cancel;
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
    Answer, ConnectionOptions, DriverError, DriverRuntime, ErrorKind, EventKind, Events,
    QueryEvent, QueryRequest, RequestHandle, Row, RowCount, ServerMessage, Session, Table, Value,
};
use timora_drivers::MySql;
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
        let (session, connect, events) = runtime.open(Arc::new(MySql), options.clone());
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

    fn messages(&self) -> Vec<ServerMessage> {
        let messages = self.output.iter().filter_map(|event| match event {
            QueryEvent::Message(message) => Some(message.clone()),
            _ => None,
        });
        messages.collect()
    }

    fn error(&self) -> &DriverError {
        self.result.as_ref().expect_err("the request succeeded")
    }
}

fn info(text: &str) -> ServerMessage {
    ServerMessage::info(text)
}

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

#[tokio::test]
async fn a_wrong_password_is_an_authentication_error_without_the_password() {
    let Some(server) = server().await else { return };
    let mut options = server.clone();
    options.password = "Wrong-password-1".into();

    let error = Database::open(&options).await.err().unwrap();

    assert_eq!(error.kind, ErrorKind::Authentication);
    assert_eq!(error.code, Some(1045));
    assert!(!format!("{error:?}").contains("Wrong-password-1"));
}

#[tokio::test]
async fn an_unverified_certificate_is_refused_unless_trusted() {
    let Some(server) = server().await else { return };
    let mut options = server.clone();
    options.trust_server_certificate = false;

    let error = Database::open(&options).await.err().unwrap();

    assert_eq!(error.kind, ErrorKind::Certificate, "{error}");
    let start = "The server's certificate could not be verified: ";
    assert!(error.message.starts_with(start), "{error}");
}

#[tokio::test]
async fn the_connection_is_encrypted() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    let rows = database.rows("SHOW STATUS LIKE 'Ssl_version'").await;
    assert!(
        matches!(&rows[0][1], Value::Text(version) if version.starts_with("TLS")),
        "{rows:?}"
    );
}

#[tokio::test]
async fn a_server_that_is_not_there_is_a_connect_error() {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let options = ConnectionOptions {
        host: "127.0.0.1".into(),
        port,
        database: None,
        user: "root".into(),
        password: "not-a-real-one".into(),
        trust_server_certificate: true,
        mongodb: Default::default(),
    };
    let error = Database::open(&options).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Connect);
    assert!(
        error.message.contains(&format!("127.0.0.1:{port}")),
        "{error}"
    );
}

#[tokio::test]
async fn every_type_arrives_as_the_closest_value() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database.run("CREATE DATABASE types; USE types").await;
    let expected = [
        ("tinyint", "-128", Value::Int(-128), "tinyint"),
        ("boolean", "true", Value::Int(1), "tinyint"),
        (
            "int unsigned",
            "4294967295",
            Value::Int(4_294_967_295),
            "int unsigned",
        ),
        (
            "bigint",
            "-9223372036854775808",
            Value::Int(i64::MIN),
            "bigint",
        ),
        (
            "bigint unsigned",
            "18446744073709551615",
            Value::Decimal("18446744073709551615".into()),
            "bigint unsigned",
        ),
        ("float", "0.1", Value::Float(0.1), "float"),
        ("double", "1e100", Value::Float(1e100), "double"),
        (
            "decimal(38, 3)",
            "-12345678901234567890.5",
            Value::Decimal("-12345678901234567890.500".into()),
            "decimal",
        ),
        ("bit(1)", "1", Value::Bool(true), "bit"),
        ("bit(12)", "2049", Value::Int(2049), "bit"),
        (
            "date",
            "'2024-02-29'",
            Value::DateTime("2024-02-29".into()),
            "date",
        ),
        (
            "time(3)",
            "'-25:00:01.5'",
            Value::DateTime("-25:00:01.500".into()),
            "time",
        ),
        (
            "datetime(6)",
            "'2024-02-29 10:11:12.123456'",
            Value::DateTime("2024-02-29 10:11:12.123456".into()),
            "datetime",
        ),
        (
            "timestamp",
            "'2024-02-29 10:11:12'",
            Value::DateTime("2024-02-29 10:11:12".into()),
            "timestamp",
        ),
        ("year", "2024", Value::Int(2024), "year"),
        ("char(3)", "'ç'", text("ç"), "char"),
        ("varchar(20)", "'ışık 😀'", text("ışık 😀"), "varchar"),
        ("text", "''", text(""), "text"),
        (
            "varchar(5) CHARACTER SET latin1",
            "'é'",
            text("é"),
            "varchar",
        ),
        ("binary(2)", "'a'", Value::Bytes(vec![b'a', 0]), "binary"),
        (
            "varbinary(9)",
            "x'00FF'",
            Value::Bytes(vec![0, 255]),
            "varbinary",
        ),
        ("blob", "x'00'", Value::Bytes(vec![0]), "blob"),
        ("enum('a', 'b')", "'b'", text("b"), "enum"),
        ("set('a', 'b')", "'a,b'", text("a,b"), "set"),
        ("json", "'{\"a\":[1]}'", text("{\"a\": [1]}"), "json"),
    ];
    let columns = expected.iter().enumerate();
    let columns: Vec<_> = columns
        .map(|(index, (name, ..))| format!("c{index} {name}"))
        .collect();
    let values: Vec<_> = expected.iter().map(|(_, value, ..)| *value).collect();
    let nulls = vec!["NULL"; expected.len()];
    let outcome = database
        .run(&format!(
            "CREATE TABLE every (id int AUTO_INCREMENT PRIMARY KEY, {});
             INSERT INTO every VALUES (1, {}), (2, {}); SELECT * FROM every ORDER BY id",
            columns.join(", "),
            values.join(", "),
            nulls.join(", ")
        ))
        .await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));

    let rows = outcome.rows();
    for (index, (name, _, value, _)) in expected.iter().enumerate() {
        assert_eq!(&rows[0][index + 1], value, "{name}");
        assert_eq!(rows[1][index + 1], Value::Null, "{name}");
    }
    let table = outcome.output.iter().find_map(|event| match event {
        QueryEvent::TableStarted(columns) => Some(columns),
        _ => None,
    });
    let names = table.unwrap()[1..].iter().map(|column| &*column.type_name);
    assert!(names.eq(expected.iter().map(|(.., name)| *name)));
}

#[tokio::test]
async fn a_script_shows_its_results_and_messages_in_order() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let outcome = database
        .run(
            "CREATE DATABASE script; USE script;
             CREATE TABLE a (id int PRIMARY KEY, name varchar(9)); -- nothing; here
             INSERT INTO a VALUES (1, 'a;'), (2, 'b');
             UPDATE a SET name = 'b' WHERE id = 2;
             SELECT id FROM a; SELECT id FROM a WHERE id = 3;
             DELETE FROM a WHERE id = 3; SELECT ROW_COUNT()",
        )
        .await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    // The row that was `b` before is counted as well.
    let expected = ["2 rows inserted", "1 row updated", "0 rows deleted"].map(info);
    assert_eq!(outcome.messages(), expected);
    let tables = |event: &&QueryEvent| matches!(event, QueryEvent::TableStarted(_));
    assert_eq!(outcome.output.iter().filter(tables).count(), 3);
    assert_eq!(
        outcome.rows(),
        [[Value::Int(1)], [Value::Int(2)], [Value::Int(0)]]
    );
    assert_eq!(database.current.as_deref(), Some("script"));

    // The current database is gone with it.
    database.rows("DROP DATABASE script").await;
    let error = database.run("SELECT * FROM a").await;
    assert_eq!(error.error().code, Some(1046));
}

#[tokio::test]
async fn programs_can_be_made_and_called() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database.run("CREATE DATABASE programs; USE programs").await;
    // Without another delimiter, and with one.
    let outcome = database
        .run(
            "CREATE PROCEDURE two() BEGIN SELECT 1; SELECT 2; END;
             CALL two()",
        )
        .await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(outcome.rows(), [[Value::Int(1)], [Value::Int(2)]]);
    let outcome = database
        .run(
            "DELIMITER $$
CREATE FUNCTION twice(a int) RETURNS int DETERMINISTIC BEGIN RETURN a * 2; END$$
DELIMITER ;
SELECT twice(4)",
        )
        .await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(outcome.rows(), [[Value::Int(8)]]);
}

#[tokio::test]
async fn an_error_ends_the_script_and_has_its_line() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    for (script, code, line) in [
        (
            "SELECT 1;\n\n-- a\nSELECT *\nFROM mysql.nothing; SELECT 2",
            1146,
            4,
        ),
        ("SELECT 1;\nSELECT 1,\n 2 FRO a;\nSELECT 2", 1064, 3),
        ("\nCREATE PROCEDURE mysql.a() BEGIN\n SELEC 1; END", 1064, 3),
    ] {
        let outcome = database.run(script).await;
        let error = outcome.error();
        assert_eq!(error.kind, ErrorKind::Server);
        assert_eq!(
            (error.code, error.line),
            (Some(code), Some(line)),
            "{error}"
        );
        assert!(outcome.rows().len() <= 1, "went on after the error");
    }
    assert_eq!(database.number("SELECT 5").await, 5);
}

#[tokio::test]
async fn warnings_are_messages() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let outcome = database.run("SELECT CAST('x' AS SIGNED)").await;
    assert_eq!(outcome.rows(), [[Value::Int(0)]]);
    let messages = outcome.messages();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert_eq!(messages[0].code, Some(1292));
    assert!(messages[0].text.starts_with("Warning: Truncated"));
}

/// Long rows, so that few of them are on the way when the server stops.
const ENDLESS: &str = "SELECT a.help_topic_id, REPEAT('y', 300) FROM mysql.help_topic a, mysql.help_topic b, \
                       mysql.help_topic c";

#[tokio::test]
async fn the_row_limit_stops_a_query_and_goes_on_with_the_next() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let mut query = QueryRequest::new(format!("{ENDLESS}; DO 0"));
    query.row_limit = 1_000;
    let request = database.session.run_query(query);
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(outcome.rows().len(), 1_000);
    assert!(outcome.output.contains(&QueryEvent::RowLimitReached(1_000)));
    // What stopped it does not stop this one.
    for number in 0..5 {
        assert_eq!(database.number(&format!("SELECT {number}")).await, number);
    }
}

#[tokio::test]
async fn a_change_with_rows_after_the_limit_runs_to_its_end() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database
        .run(
            "CREATE DATABASE long_one; USE long_one; CREATE TABLE a (id int);
             CREATE PROCEDURE p() BEGIN
             SELECT ordinal_position FROM information_schema.columns;
             DO SLEEP(1); INSERT INTO a VALUES (1); END",
        )
        .await;
    let mut query = QueryRequest::new("CALL p()");
    query.row_limit = 10;
    let request = database.session.run_query(query);
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(outcome.rows().len(), 10);
    assert_eq!(database.number("SELECT COUNT(*) FROM a").await, 1);
}

#[tokio::test]
async fn one_result_can_be_read_completely() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database
        .run("SET SESSION cte_max_recursion_depth = 100000; USE sys")
        .await;
    let query = "SELECT 'other'; WITH RECURSIVE n (id) AS (SELECT 1 UNION ALL SELECT id + 1 \
                 FROM n WHERE id < 50000) SELECT id FROM n; SELECT DATABASE()";
    let request = QueryRequest::complete(query, 1, Some("mysql".into()));
    let request = database.session.run_query(request);
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    let rows = outcome.rows();
    assert!(
        rows.into_iter()
            .eq((1..=50_000).map(|id| vec![Value::Int(id)]))
    );
    assert_eq!(database.rows("SELECT DATABASE()").await, [[text("sys")]]);
}

/// A server could ask for any file of the user.
#[tokio::test]
async fn no_local_file_is_sent() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let outcome = database
        .run(
            "CREATE DATABASE files; USE files; CREATE TABLE a (line text);
             LOAD DATA LOCAL INFILE '/etc/hostname' INTO TABLE a",
        )
        .await;
    assert!(outcome.result.is_err(), "{outcome:?}");
    let mut database = Database::open(server).await.unwrap();
    assert_eq!(database.number("SELECT COUNT(*) FROM files.a").await, 0);
}

#[tokio::test]
async fn a_session_that_the_server_ends_is_lost() {
    let Some(server) = server().await else { return };
    let mut watcher = Database::open(server).await.unwrap();
    let mut database = Database::open(server).await.unwrap();
    let id = database.number("SELECT CONNECTION_ID()").await;
    watcher.rows(&format!("KILL {id}")).await;
    let outcome = database.run("SELECT 1").await;
    assert_eq!(outcome.error().kind, ErrorKind::ConnectionLost);
}
