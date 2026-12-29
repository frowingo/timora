//! Proves that cancelling stops the work on the server.
//!
//! A second connection watches what the server itself reports, so a client that
//! only stops waiting does not pass.

use std::time::{Duration, Instant};

use timora_core::{ConnectionOptions, ErrorKind, EventKind, QueryEvent, QueryRequest};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _, copy},
    net::{TcpListener, TcpStream},
    time::sleep,
};

use super::{Database, server};

const SESSION_ID: &str = "SELECT pg_backend_pid()";

impl Database {
    /// Whether the server is working on a request of this session.
    async fn is_running(&mut self, session: i64) -> bool {
        self.number(&format!(
            "SELECT count(*) FROM pg_stat_activity WHERE pid = {session} AND state = 'active'"
        ))
        .await
            > 0
    }

    async fn wait_until_running(&mut self, session: i64) {
        let since = Instant::now();
        while !self.is_running(session).await {
            assert!(since.elapsed() < Duration::from_secs(10), "not running");
            sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn the_server_ends_a_cancelled_request_and_keeps_the_session() {
    let Some(server) = server().await else { return };
    let mut watcher = Database::open(server).await.unwrap();
    let mut database = Database::open(server).await.unwrap();
    let session = database.number(SESSION_ID).await;
    database.rows("CREATE TEMP TABLE kept (id int)").await;

    for sql in [
        "SELECT pg_sleep(60)",
        "INSERT INTO kept VALUES (1); DO $$ BEGIN PERFORM pg_sleep(60); END $$; SELECT 1",
        "SELECT 1; SELECT count(*) FROM generate_series(1, 100000000000)",
    ] {
        let request = database.session.run_query(QueryRequest::new(sql));
        watcher.wait_until_running(session).await;
        let since = Instant::now();
        request.cancel();
        let outcome = database.finish(&request).await;
        assert_eq!(outcome.error().kind, ErrorKind::Cancelled, "{sql}");
        assert!(since.elapsed() < Duration::from_secs(4), "{sql}");
        assert!(!watcher.is_running(session).await, "{sql}");
        assert_eq!(database.number(SESSION_ID).await, session, "{sql}");
    }
    // The statement before the cancelled one had ended.
    assert_eq!(database.number("SELECT count(*) FROM kept").await, 1);
}

/// As the server does it for everybody: the transaction has failed, but is open.
#[tokio::test]
async fn a_cancelled_transaction_waits_for_its_rollback() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let session = database.number(SESSION_ID).await;
    let request = database.session.run_query(QueryRequest::new(
        "BEGIN; CREATE TEMP TABLE gone (id int); SELECT pg_sleep(60)",
    ));
    sleep(Duration::from_millis(300)).await;
    request.cancel();
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Cancelled);
    let outcome = database.run("SELECT 1").await;
    assert!(outcome.error().message.contains("transaction is aborted"));
    database.rows("ROLLBACK").await;
    assert_eq!(database.number(SESSION_ID).await, session);
}

/// Repeated, because it depends on how far the response has been read.
#[tokio::test]
async fn cancelling_while_rows_arrive_keeps_the_session() {
    let Some(server) = server().await else { return };
    let mut watcher = Database::open(server).await.unwrap();
    let mut database = Database::open(server).await.unwrap();
    let session = database.number(SESSION_ID).await;

    for round in 0..30 {
        let mut query =
            QueryRequest::new("SELECT generate_series(1, 1000000000), repeat('y', 200)");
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

/// Cancelling races with the start and the end of the query. Whoever wins, the next
/// request gets its own answer and is not cancelled itself.
#[tokio::test]
async fn cancelling_at_any_moment_never_mixes_up_answers() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let session = database.number(SESSION_ID).await;

    for round in 0..100_u64 {
        let request = database
            .session
            .run_query(QueryRequest::new("SELECT pg_sleep(0.010); SELECT -1"));
        sleep(Duration::from_micros(round * 200)).await;
        request.cancel();
        database.finish(&request).await;

        let expected = i64::try_from(round).unwrap();
        assert_eq!(database.number(&format!("SELECT {round}")).await, expected);
    }
    assert_eq!(database.number(SESSION_ID).await, session);
}

/// Passes the first connection on as it is, and what is sent on the
/// others with a delay.
async fn slow_for_signals(server: &ConnectionOptions) -> ConnectionOptions {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let address = (server.host.clone(), server.port);
    tokio::spawn(async move {
        let mut delay = Duration::ZERO;
        while let Ok((client, _)) = listener.accept().await {
            let address = address.clone();
            tokio::spawn(async move {
                let server = TcpStream::connect(address).await.unwrap();
                let (mut answers, mut requests) = server.into_split();
                let (mut client_in, mut client_out) = client.into_split();
                tokio::spawn(async move { copy(&mut answers, &mut client_out).await });
                let mut bytes = [0; 4096];
                while let Ok(count @ 1..) = client_in.read(&mut bytes).await {
                    sleep(delay).await;
                    if requests.write_all(&bytes[..count]).await.is_err() {
                        return;
                    }
                }
            });
            delay = Duration::from_millis(400);
        }
    });
    ConnectionOptions {
        host: "127.0.0.1".into(),
        port,
        ..server.clone()
    }
}

/// The signal takes a way of its own and can be slower than the statement.
#[tokio::test]
async fn a_late_signal_does_not_stop_the_next_statement() {
    let Some(server) = server().await else { return };
    let options = slow_for_signals(server).await;
    let mut database = Database::open(&options).await.unwrap();
    for _ in 0..3 {
        let sql = "SELECT pg_sleep(0.1)";
        let request = database.session.run_query(QueryRequest::new(sql));
        sleep(Duration::from_millis(20)).await;
        request.cancel();
        let outcome = database.finish(&request).await;
        assert_eq!(outcome.error().kind, ErrorKind::Cancelled);
        database.rows("SELECT pg_sleep(0.8)").await;
    }
}
