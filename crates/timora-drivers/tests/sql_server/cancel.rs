//! Proves that cancelling stops the work on the server.
//!
//! A second connection watches what the server itself reports, so a client that
//! only stops waiting does not pass.

use std::time::{Duration, Instant};

use secrecy::ExposeSecret;
use timora_core::{ErrorKind, EventKind, QueryEvent, QueryRequest};
use tokio::{net::TcpStream, time::sleep};
use tokio_util::compat::TokioAsyncWriteCompatExt;

use super::{Database, server};

const SESSION_ID: &str = "SELECT CAST(@@SPID AS int)";

impl Database {
    /// Whether the server is working on a request of this session.
    async fn is_running(&mut self, session: i64) -> bool {
        self.number(&format!(
            "SELECT COUNT(*) FROM sys.dm_exec_requests WHERE session_id = {session}"
        ))
        .await
            > 0
    }

    async fn wait_until_running(&mut self, session: i64, running: bool) {
        let since = Instant::now();
        while self.is_running(session).await != running {
            assert!(
                since.elapsed() < Duration::from_secs(10),
                "session {session}: running is still {}",
                !running
            );
            sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn the_server_receives_the_signal_and_ends_the_request() {
    let Some(server) = server().await else { return };
    let mut watcher = Database::open(server).await.unwrap();
    // The server's own record of the cancel signals it receives.
    watcher
        .rows(
            "CREATE EVENT SESSION timora ON SERVER
             ADD EVENT sqlserver.attention (ACTION (sqlserver.session_id))
             ADD TARGET package0.ring_buffer WITH (MAX_DISPATCH_LATENCY = 1 SECONDS);
             ALTER EVENT SESSION timora ON SERVER STATE = START",
        )
        .await;
    let mut database = Database::open(server).await.unwrap();
    let session = database.number(SESSION_ID).await;

    let request = database
        .session
        .run_query(QueryRequest::new("WAITFOR DELAY '00:01:00'"));
    watcher.wait_until_running(session, true).await;
    request.cancel();
    let outcome = database.finish(&request).await;

    assert_eq!(outcome.error().kind, ErrorKind::Cancelled);
    assert!(!watcher.is_running(session).await);

    let signals = format!(
        "SELECT CAST(t.target_data AS xml).value(
             'count(//event[@name=\"attention\"]
              [action[@name=\"session_id\"]/value = {session}])', 'int')
         FROM sys.dm_xe_session_targets t
         JOIN sys.dm_xe_sessions s ON s.address = t.event_session_address
         WHERE s.name = 'timora'"
    );
    let since = Instant::now();
    while watcher.number(&signals).await == 0 {
        assert!(since.elapsed() < Duration::from_secs(15), "no signal");
        sleep(Duration::from_millis(200)).await;
    }
}

/// Uses tiberius directly, to hold on to the connection. It shows that the
/// server goes on without the signal, and that the signal is what stops it and
/// not the end of the connection.
#[tokio::test]
async fn the_signal_stops_the_server_and_a_client_that_stops_waiting_does_not() {
    let Some(server) = server().await else { return };
    let mut watcher = Database::open(server).await.unwrap();
    let mut config = tiberius::Config::new();
    config.host(&server.host);
    config.port(server.port);
    config.trust_cert();
    config.authentication(tiberius::AuthMethod::sql_server(
        &server.user,
        server.password.expose_secret(),
    ));
    let tcp = TcpStream::connect(config.get_addr()).await.unwrap();
    let mut client = tiberius::Client::connect(config, tcp.compat_write())
        .await
        .unwrap();
    let row = client.simple_query(SESSION_ID).await.unwrap().into_row();
    let session: i32 = row.await.unwrap().unwrap().get(0).unwrap();
    let session = i64::from(session);

    let query = client.simple_query("WAITFOR DELAY '00:01:00'");
    let waited = tokio::time::timeout(Duration::from_millis(300), query).await;
    assert!(waited.is_err());
    drop(waited);
    sleep(Duration::from_secs(2)).await;
    assert!(watcher.is_running(session).await);

    client.cancel_query().await.unwrap();
    watcher.wait_until_running(session, false).await;
    let connected =
        format!("SELECT COUNT(*) FROM sys.dm_exec_sessions WHERE session_id = {session}");
    assert_eq!(watcher.number(&connected).await, 1);
    drop(client);
}

#[tokio::test]
async fn cancelling_stops_changes_from_being_made() {
    let Some(server) = server().await else { return };
    let mut watcher = Database::open(server).await.unwrap();
    let mut database = Database::open(server).await.unwrap();
    watcher
        .rows("CREATE TABLE tempdb.dbo.changes (id int)")
        .await;

    let request = database.session.run_query(QueryRequest::new(
        "SET NOCOUNT ON; WHILE 1 = 1 INSERT tempdb.dbo.changes VALUES (1)",
    ));
    let count = "SELECT COUNT(*) FROM tempdb.dbo.changes WITH (NOLOCK)";
    while watcher.number(count).await < 100 {
        sleep(Duration::from_millis(20)).await;
    }
    request.cancel();
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Cancelled);

    let rows = watcher.number(count).await;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(watcher.number(count).await, rows);
}

#[tokio::test]
async fn a_cancelled_query_keeps_the_session_and_its_transaction() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let session = database.number(SESSION_ID).await;
    database.rows("CREATE TABLE #kept (id int)").await;

    // The server reports the new transaction in the response that is cancelled.
    let request = database.session.run_query(QueryRequest::new(
        "BEGIN TRANSACTION; INSERT #kept VALUES (1); WAITFOR DELAY '00:01:00'",
    ));
    sleep(Duration::from_millis(500)).await;
    request.cancel();
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Cancelled);

    assert_eq!(database.number(SESSION_ID).await, session);
    assert_eq!(database.number("SELECT @@TRANCOUNT").await, 1);
    assert_eq!(database.number("SELECT COUNT(*) FROM #kept").await, 1);
    database.rows("ROLLBACK").await;
    assert_eq!(database.number("SELECT COUNT(*) FROM #kept").await, 0);
}

/// Repeated, because it depends on how far the response has been read. Many of
/// these cancel inside a row.
#[tokio::test]
async fn cancelling_while_rows_arrive_keeps_the_session() {
    let Some(server) = server().await else { return };
    let mut watcher = Database::open(server).await.unwrap();
    let mut database = Database::open(server).await.unwrap();
    let session = database.number(SESSION_ID).await;

    for round in 0..30 {
        let mut query = QueryRequest::new(
            "SELECT a.name, b.name, REPLICATE('y', a.column_id * 7 % 500)
             FROM sys.all_columns a CROSS JOIN sys.all_columns b",
        );
        // Both below and above the row limit.
        query.row_limit = if round % 2 == 0 { 1_000 } else { usize::MAX };
        let request = database.session.run_query(query);
        loop {
            let event = database.next().await.unwrap();
            if matches!(event.kind, EventKind::Query(QueryEvent::Rows(_))) {
                break;
            }
        }
        sleep(Duration::from_millis(round * 2)).await;
        request.cancel();
        let outcome = database.finish(&request).await;

        assert_eq!(outcome.error().kind, ErrorKind::Cancelled);
        assert!(!watcher.is_running(session).await, "round {round}");
        assert_eq!(database.number(SESSION_ID).await, session, "round {round}");
    }
}

/// Cancelling races with the end of the query. Whoever wins, the next request
/// gets its own answer and not a leftover.
#[tokio::test]
async fn cancelling_a_query_that_is_just_ending_never_mixes_up_answers() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    for round in 0..60_u64 {
        let request = database
            .session
            .run_query(QueryRequest::new("WAITFOR DELAY '00:00:00.020'; SELECT -1"));
        sleep(Duration::from_millis(15 + round % 15)).await;
        request.cancel();
        database.finish(&request).await;

        let sql = format!("SELECT {round}");
        let expected = i64::try_from(round).unwrap();
        assert_eq!(database.number(&sql).await, expected);
    }
}

/// This one never gets to a first result.
#[tokio::test]
async fn cancelling_an_endless_print_stops_it() {
    let Some(server) = server().await else { return };
    let mut watcher = Database::open(server).await.unwrap();
    let mut database = Database::open(server).await.unwrap();
    let session = database.number(SESSION_ID).await;

    let request = database
        .session
        .run_query(QueryRequest::new("WHILE 1 = 1 PRINT 'again and again'"));
    loop {
        let event = database.next().await.unwrap();
        if event.kind == EventKind::Query(QueryEvent::MessageLimitReached) {
            break;
        }
    }
    request.cancel();
    let outcome = database.finish(&request).await;

    assert_eq!(outcome.error().kind, ErrorKind::Cancelled);
    watcher.wait_until_running(session, false).await;
    assert_eq!(database.number(SESSION_ID).await, session);
}
