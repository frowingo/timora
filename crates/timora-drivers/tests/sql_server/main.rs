//! Tests the SQL Server driver against a real server, through the same bridge
//! the app uses. They need Docker and are skipped without it.

// Clippy only recognises test functions, not the helpers in this file.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod cancel;
mod container;

use std::{sync::Arc, time::Duration};

use container::server;
use timora_core::{
    Answer, ConnectionOptions, Driver as _, DriverError, DriverRuntime, ErrorKind, EventKind,
    Events, MessageKind, QueryEvent, QueryRequest, Reach, RequestHandle, Row, RowCount, Scope,
    ServerMessage, Session, Table, Value,
};
use timora_drivers::SqlServer;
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
        let (session, connect, events) = runtime.open(Arc::new(SqlServer), options.clone());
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

/// The number of rows is well past the usual limit and the queue.
const MANY: i64 = 50_000;

#[tokio::test]
async fn one_result_can_be_read_completely() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database.run("CREATE TABLE #kept (id int)").await;
    database
        .run("INSERT #kept SELECT value FROM GENERATE_SERIES(1, 50000)")
        .await;

    // Among other results, on another database, with the same session.
    let query = "SELECT 'other' AS a; PRINT DB_NAME()
GO
SELECT id FROM #kept ORDER BY id; SELECT 'last' AS b";
    let request = QueryRequest::complete(query, 1, Some("tempdb".into()));
    let request = database.session.run_query(request);
    let outcome = database.finish(&request).await;

    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    let rows = outcome.rows();
    assert!(
        rows.into_iter()
            .eq((1..=MANY).map(|id| vec![Value::Int(id)]))
    );
    let tables = |event: &&QueryEvent| matches!(event, QueryEvent::TableStarted(_));
    assert_eq!(outcome.output.iter().filter(tables).count(), 1);
    assert!(outcome.messages().contains(&info("tempdb")));

    assert_eq!(database.current.as_deref(), Some("master"));
    assert_eq!(
        database.rows("SELECT DB_NAME()").await,
        [[Value::Text("master".into())]]
    );
}

#[tokio::test]
async fn reading_a_complete_result_can_be_cancelled() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database.run("CREATE TABLE #kept (id int)").await;

    let endless = "SELECT a.object_id FROM sys.all_objects a, sys.all_objects b, sys.all_objects c";
    let request = QueryRequest::complete(endless, 0, Some("tempdb".into()));
    let request = database.session.run_query(request);
    let mut rows = 0;
    while rows <= 5_000 {
        if let EventKind::Query(QueryEvent::Rows(batch)) = database.next().await.unwrap().kind {
            rows += batch.len();
        }
    }
    request.cancel();
    assert_eq!(
        database.finish(&request).await.error().kind,
        ErrorKind::Cancelled
    );

    // The session is as it was.
    assert_eq!(database.number("SELECT COUNT(*) FROM #kept").await, 0);
    assert_eq!(
        database.rows("SELECT DB_NAME()").await,
        [[Value::Text("master".into())]]
    );
}

fn info(text: &str) -> ServerMessage {
    ServerMessage::info(text)
}

#[tokio::test]
async fn a_wrong_password_is_an_authentication_error_without_the_password() {
    let Some(server) = server().await else { return };
    let mut options = server.clone();
    options.password = "Wrong-password-1".into();

    let error = Database::open(&options).await.err().unwrap();

    assert_eq!(error.kind, ErrorKind::Authentication);
    assert_eq!(error.code, Some(18456));
    assert!(!format!("{error:?}").contains("Wrong-password-1"));
}

#[tokio::test]
async fn an_unverified_certificate_is_refused_unless_trusted() {
    let Some(server) = server().await else { return };
    let mut options = server.clone();
    options.trust_server_certificate = false;

    let error = Database::open(&options).await.err().unwrap();

    assert_eq!(error.kind, ErrorKind::Certificate);
    assert!(
        error
            .message
            .starts_with("The server's certificate could not be verified: "),
        "{error}"
    );
    assert!(!error.message.contains("Config::"), "{error}");
}

/// Needs no server.
#[tokio::test]
async fn a_closed_port_is_a_connect_error() {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let options = ConnectionOptions {
        host: "127.0.0.1".into(),
        port,
        database: None,
        user: "nobody".into(),
        password: String::new().into(),
        trust_server_certificate: true,
    };

    let error = Database::open(&options).await.err().unwrap();

    assert_eq!(error.kind, ErrorKind::Connect);
}

#[tokio::test]
async fn lists_databases_schemas_tables_and_estimates() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    // Names that break a query which does not quote them.
    let name = "odd]na'me";
    database.rows("CREATE DATABASE [odd]]na'me]").await;
    let mut setup = server.clone();
    setup.database = Some(name.into());
    let mut inside = Database::open(&setup).await.unwrap();
    inside.rows("CREATE SCHEMA [it's]").await;
    inside
        .rows(
            "CREATE TABLE dbo.heap (id int);
             CREATE TABLE [it's].[clustered] (id int PRIMARY KEY, other int INDEX second);
             CREATE TABLE [it's].[empty] (id int);
             INSERT dbo.heap SELECT TOP 1234 1 FROM sys.all_columns;
             INSERT [it's].[clustered] SELECT TOP 50 ROW_NUMBER() OVER (ORDER BY name), 1
             FROM sys.all_columns",
        )
        .await;

    let request = database.session.list_databases();
    let answer = database.finish(&request).await.result.unwrap();
    let Answer::Databases(databases) = answer else {
        panic!("{answer:?}")
    };
    assert!(databases.contains(&"master".into()) && databases.contains(&name.into()));

    let request = database.session.list_schemas(name);
    assert_eq!(
        database.finish(&request).await.result,
        Ok(Answer::Schemas(vec!["dbo".into(), "it's".into()]))
    );

    let table = |schema: &str, name: &str| Table {
        schema: Some(schema.into()),
        name: name.into(),
    };
    let all = Scope {
        database: name.into(),
        schema: None,
    };
    let request = database.session.list_tables(all.clone());
    assert_eq!(
        database.finish(&request).await.result,
        Ok(Answer::Tables(vec![
            table("dbo", "heap"),
            table("it's", "clustered"),
            table("it's", "empty"),
        ]))
    );

    let one = Scope {
        schema: Some("it's".into()),
        ..all
    };
    let request = database.session.estimate_row_counts(one);
    let answer = database.finish(&request).await.result.unwrap();
    let Answer::RowCounts(counts) = answer else {
        panic!("{answer:?}")
    };
    let counts: Vec<_> = counts
        .into_iter()
        .map(|count| (count.table, count.rows))
        .collect();
    assert_eq!(
        counts,
        [
            (table("it's", "clustered"), RowCount::Estimated(50)),
            (table("it's", "empty"), RowCount::Estimated(0)),
        ]
    );

    let request = database.session.list_schemas("missing");
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Server);
}

#[tokio::test]
async fn the_current_database_is_known_and_can_be_changed() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    assert_eq!(database.current.as_deref(), Some("master"));
    // A name that looks like the end of the server's own report.
    database.rows("CREATE DATABASE [a' to 'b]").await;
    database.rows("CREATE TABLE #kept (id int)").await;

    let request = database.session.use_database("tempdb");
    let result = database.finish(&request).await.result;
    assert_eq!(result, Ok(Answer::DatabaseUsed));
    assert_eq!(database.current.as_deref(), Some("tempdb"));
    assert_eq!(database.number("SELECT COUNT(*) FROM #kept").await, 0);

    // A query can do it too, also when it fails or is cancelled afterwards.
    database.run("USE master; SELECT 1 / 0").await;
    assert_eq!(database.current.as_deref(), Some("master"));
    let query = "USE tempdb; WAITFOR DELAY '00:01:00'";
    let request = database.session.run_query(QueryRequest::new(query));
    tokio::time::sleep(Duration::from_millis(500)).await;
    request.cancel();
    assert_eq!(
        database.finish(&request).await.error().kind,
        ErrorKind::Cancelled
    );
    assert_eq!(database.current.as_deref(), Some("tempdb"));

    let request = database.session.use_database("missing");
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Server);
    assert_eq!(database.current.as_deref(), Some("tempdb"));

    let request = database.session.use_database("a' to 'b");
    database.finish(&request).await.result.unwrap();
    assert_eq!(database.current.as_deref(), Some("a' to 'b"));
    let name = "SELECT CASE DB_NAME() WHEN N'a'' to ''b' THEN 1 ELSE 0 END";
    assert_eq!(database.number(name).await, 1);
}

#[tokio::test]
async fn values_look_as_they_do_on_the_server() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let text = |text: &str| Value::Text(text.into());
    let decimal = |text: &str| Value::Decimal(text.into());
    let time = |text: &str| Value::DateTime(text.into());

    for (sql, type_name, value) in [
        ("CAST(255 AS tinyint)", "tinyint", Value::Int(255)),
        ("CAST(-2 AS smallint)", "smallint", Value::Int(-2)),
        ("-3", "int", Value::Int(-3)),
        (
            "CAST(9223372036854775807 AS bigint)",
            "bigint",
            Value::Int(i64::MAX),
        ),
        ("CAST(NULL AS int)", "int", Value::Null),
        ("CAST(1 AS bit)", "bit", Value::Bool(true)),
        ("CAST(0.1 AS real)", "real", Value::Float(0.1)),
        ("CAST(0.1 AS float)", "float", Value::Float(0.1)),
        ("CAST(-0.50 AS decimal(5, 2))", "decimal", decimal("-0.50")),
        (
            "CAST('12345678901234567890123456789012345.678' AS decimal(38, 3))",
            "decimal",
            decimal("12345678901234567890123456789012345.678"),
        ),
        ("CAST(-1.5 AS money)", "money", decimal("-1.5000")),
        // tiberius does not tell the small types from the large ones.
        ("CAST(2 AS smallmoney)", "money", decimal("2.0000")),
        ("N'çığ 🦀'", "nvarchar", text("çığ 🦀")),
        ("CAST('a' AS char(3))", "char", text("a  ")),
        (
            "REPLICATE(CAST(N'x' AS nvarchar(max)), 9000)",
            "nvarchar",
            text(&"x".repeat(9_000)),
        ),
        ("CAST('<a>1</a>' AS xml)", "xml", text("<a>1</a>")),
        ("0x00FF", "varbinary", Value::Bytes(vec![0, 255])),
        (
            "CAST('0E984725-C51C-4BF4-9960-E1C80E27ABA0' AS uniqueidentifier)",
            "uniqueidentifier",
            Value::Id("0E984725-C51C-4BF4-9960-E1C80E27ABA0".into()),
        ),
        ("CAST('2024-02-29' AS date)", "date", time("2024-02-29")),
        (
            "CAST('23:59:59.1234567' AS time)",
            "time",
            time("23:59:59.1234567"),
        ),
        (
            "CAST('1753-01-01T23:59:59.997' AS datetime)",
            "datetime",
            time("1753-01-01 23:59:59.997"),
        ),
        (
            "CAST('2024-02-29T12:34:00' AS smalldatetime)",
            "datetime",
            time("2024-02-29 12:34:00"),
        ),
        (
            "CAST('9999-12-31T23:59:59.999' AS datetime2(3))",
            "datetime2",
            time("9999-12-31 23:59:59.999"),
        ),
        (
            "CAST('2024-03-01T00:30:00+01:30' AS datetimeoffset(0))",
            "datetimeoffset",
            time("2024-03-01 00:30:00 +01:30"),
        ),
        ("CAST(7 AS sql_variant)", "sql_variant", Value::Int(7)),
    ] {
        let outcome = database.run(&format!("SELECT {sql} AS v")).await;
        let Some(QueryEvent::TableStarted(columns)) = outcome.output.first() else {
            panic!("{sql}: {outcome:?}")
        };
        assert_eq!(columns[0].name, "v");
        assert_eq!(columns[0].type_name, type_name, "{sql}");
        assert_eq!(outcome.rows(), [[value]], "{sql}");
    }
}

#[tokio::test]
async fn messages_arrive_in_order_and_errors_have_a_line() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    let outcome = database
        .run(
            "PRINT 'before';
             SELECT 1;
             RAISERROR ('between', 0, 1) WITH NOWAIT;
             SELECT 2;
             USE tempdb;
             SELECT 1 / 0;
             RAISERROR ('second error', 16, 1);
             PRINT 'after'",
        )
        .await;

    let steps: Vec<_> = outcome
        .output
        .iter()
        .filter_map(|event| match event {
            QueryEvent::Rows(rows) => Some(format!("{:?}", rows[0][0])),
            QueryEvent::Message(message) => Some(message.text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        steps,
        [
            "before",
            "Int(1)",
            "between",
            "Int(2)",
            // Also proves that the driver listens to the right place: the
            // change of database is reported there a second time.
            "Changed database context to 'tempdb'.",
            "second error",
            "after",
        ]
    );
    assert_eq!(outcome.messages()[3].kind, MessageKind::Error);
    assert_eq!(outcome.messages()[3].code, Some(50000));
    let error = outcome.error();
    assert_eq!(error.kind, ErrorKind::Server);
    assert_eq!((error.code, error.line), (Some(8134), Some(6)));

    // An error of the server does not end the session.
    assert_eq!(database.number("SELECT 3").await, 3);
}

#[tokio::test]
async fn messages_arrive_while_the_query_is_running() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    let request = database.session.run_query(QueryRequest::new(
        "RAISERROR ('working', 0, 1) WITH NOWAIT; WAITFOR DELAY '00:01:00'",
    ));

    let event = database.next().await.unwrap();
    assert_eq!(event.request, request.id());
    assert_eq!(
        event.kind,
        EventKind::Query(QueryEvent::Message(info("working")))
    );
}

#[tokio::test]
async fn statements_after_the_row_limit_still_run() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database.rows("CREATE TABLE #done (id int)").await;

    let outcome = database
        .run(
            "SELECT TOP 5000 a.object_id FROM sys.all_columns a;
             INSERT #done VALUES (1);
             PRINT 'inserted'",
        )
        .await;

    assert_eq!(outcome.rows().len(), 1_000);
    assert!(outcome.output.contains(&QueryEvent::RowLimitReached(1_000)));
    assert!(outcome.messages().contains(&info("inserted")));
    assert_eq!(database.number("SELECT COUNT(*) FROM #done").await, 1);
}

#[tokio::test]
async fn a_connection_the_server_closes_ends_the_session() {
    let Some(server) = server().await else { return };
    let mut victim = Database::open(server).await.unwrap();
    let id = victim.number("SELECT CAST(@@SPID AS int)").await;
    let request = victim
        .session
        .run_query(QueryRequest::new("WAITFOR DELAY '00:01:00'"));

    let mut other = Database::open(server).await.unwrap();
    other.rows(&format!("KILL {id}")).await;

    let outcome = victim.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::ConnectionLost);
    assert_eq!(victim.next().await, None);
}

#[tokio::test]
async fn statements_say_how_many_rows_they_changed() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    let outcome = database
        .run(
            "CREATE TABLE #t (id int PRIMARY KEY);
             INSERT #t SELECT TOP 1500 ROW_NUMBER() OVER (ORDER BY object_id) FROM sys.all_columns;
             UPDATE #t SET id = id WHERE id = 1;
             UPDATE #t SET id = id WHERE id = 0;
             SELECT TOP 2 id FROM #t;
             DECLARE @id int; SELECT @id = 1;
             MERGE #t USING (VALUES (1), (-1)) AS s (id) ON #t.id = s.id
                 WHEN MATCHED THEN DELETE WHEN NOT MATCHED THEN INSERT VALUES (id);
             EXEC ('DELETE #t WHERE id < 4');
             SET NOCOUNT ON;
             DELETE #t;
             SET NOCOUNT OFF;",
        )
        .await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    let changes = ["1,500 rows inserted", "1 row updated", "0 rows updated"];
    let more = ["2 rows changed", "3 rows deleted"];
    let expected: Vec<_> = changes.iter().chain(&more).map(|text| info(text)).collect();
    assert_eq!(outcome.messages(), expected);

    let outcome = database
        .run("INSERT #t VALUES (1), (2); INSERT #t VALUES (1)")
        .await;
    assert_eq!(outcome.error().code, Some(2627));
    let texts: Vec<_> = outcome.messages().into_iter().map(|m| m.text).collect();
    assert_eq!(
        texts,
        ["2 rows inserted", "The statement has been terminated."]
    );
}

#[tokio::test]
async fn a_script_runs_batch_by_batch_in_one_session() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    // CREATE PROCEDURE must be the first statement of a batch.
    let outcome = database
        .run(
            "CREATE TABLE #t (id int IDENTITY, note varchar(10))
GO
CREATE PROCEDURE #add AS INSERT #t VALUES ('
GO
')
GO
EXEC #add
go 3 -- times
SELECT COUNT(*) FROM #t",
        )
        .await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(outcome.rows(), [[Value::Int(3)]]);
    assert_eq!(outcome.messages(), vec![info("1 row inserted"); 3]);
}

#[tokio::test]
async fn a_script_goes_on_after_a_batch_that_failed() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    let outcome = database
        .run("PRINT 'a'\nGO\n\nSELECT * FROM missing\nGO\nPRINT 'b'\nGO\nSELECT 1 / 0")
        .await;

    let messages = outcome.messages();
    let messages: Vec<_> = messages.iter().map(|m| (m.code, m.line)).collect();
    let (missing, division) = ((Some(208), Some(4)), (Some(8134), Some(8)));
    assert_eq!(messages, [(None, None), missing, (None, None), division]);
    assert_eq!(outcome.error().message, "2 of 4 batches failed.");

    // A lost connection ends it.
    let outcome = database
        .run("RAISERROR ('gone', 20, 1) WITH LOG\nGO\nPRINT 'b'")
        .await;
    assert_eq!(outcome.error().kind, ErrorKind::ConnectionLost);
    assert!(!outcome.messages().contains(&info("b")));
}

#[tokio::test]
async fn cancelling_also_stops_the_batches_that_follow() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database.rows("CREATE TABLE #done (id int)").await;

    let query = "RAISERROR ('go', 0, 1) WITH NOWAIT; WAITFOR DELAY '00:01:00'
GO 5
INSERT #done VALUES (1)";
    let request = database.session.run_query(QueryRequest::new(query));
    database.next().await.unwrap();
    request.cancel();
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Cancelled);
    assert_eq!(database.number("SELECT COUNT(*) FROM #done").await, 0);
}

#[tokio::test]
async fn one_connection_reaches_every_database_of_a_server() {
    let Some(server) = server().await else { return };
    let mut options = server.clone();
    options.host = format!("tcp:{},{}", server.host, server.port);
    options.port = 1;

    let connection = SqlServer.connect(&options).await.unwrap();

    assert_eq!(connection.reach(), Reach::Server);
}
