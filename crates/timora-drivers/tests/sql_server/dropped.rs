//! Loses the connection to the server in the middle of a query.

use std::time::{Duration, Instant};

use timora_core::{ConnectionOptions, ErrorKind, EventKind, QueryEvent, QueryRequest};

use super::{Database, proxy::Proxy, server};

async fn behind_proxy(server: &ConnectionOptions) -> (Proxy, ConnectionOptions) {
    let proxy = Proxy::new(&server.host, server.port).await;
    let options = ConnectionOptions {
        port: proxy.port,
        ..server.clone()
    };
    (proxy, options)
}

#[tokio::test]
async fn a_connection_that_drops_while_the_server_works_is_an_error() {
    let Some(server) = server().await else { return };
    let (proxy, options) = behind_proxy(server).await;
    let mut database = Database::open(&options).await.unwrap();

    let request = database.session.run_query(QueryRequest::new(
        "RAISERROR ('working', 0, 1) WITH NOWAIT; WAITFOR DELAY '00:01:00'",
    ));
    database.next().await.unwrap();
    let since = Instant::now();
    proxy.cut();
    let outcome = database.finish(&request).await;

    let error = outcome.error();
    assert_eq!(error.kind, ErrorKind::ConnectionLost);
    assert_eq!(
        error.message,
        "The connection to the server was lost: the server or the network ended it."
    );
    assert!(since.elapsed() < Duration::from_secs(5));
    assert_eq!(database.next().await, None, "the session is over");

    // While the server is away, and when it is back.
    let error = Database::open(&options).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Connect);
    proxy.restore();
    let mut database = Database::open(&options).await.unwrap();
    assert_eq!(database.number("SELECT 1").await, 1);
}

/// A result that is not complete must never look complete. Repeated, because it
/// depends on where in a row or between two of them the data ends.
#[tokio::test]
async fn a_connection_that_drops_while_rows_arrive_keeps_them_and_is_an_error() {
    let Some(server) = server().await else { return };
    let (proxy, options) = behind_proxy(server).await;

    for round in 0..10 {
        proxy.restore();
        let mut database = Database::open(&options).await.unwrap();
        let mut query = QueryRequest::new(
            "SELECT a.name, REPLICATE('y', a.column_id * 7 % 500)
             FROM sys.all_columns a CROSS JOIN sys.all_columns b",
        );
        query.row_limit = if round % 2 == 0 { 1_000 } else { usize::MAX };
        let request = database.session.run_query(query);
        loop {
            let event = database.next().await.unwrap();
            if matches!(event.kind, EventKind::Query(QueryEvent::Rows(_))) {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(round * 3)).await;
        proxy.cut();
        let outcome = database.finish(&request).await;
        assert_eq!(
            outcome.error().kind,
            ErrorKind::ConnectionLost,
            "round {round}"
        );
        assert_eq!(database.next().await, None, "round {round}");
    }
}

/// Such as after the computer slept. It is noticed with the next request.
#[tokio::test]
async fn a_connection_that_drops_while_nothing_runs_ends_the_next_request() {
    let Some(server) = server().await else { return };
    let (proxy, options) = behind_proxy(server).await;
    let mut database = Database::open(&options).await.unwrap();
    proxy.cut();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let outcome = database.run("SELECT 1").await;
    assert_eq!(outcome.error().kind, ErrorKind::ConnectionLost);
    assert_eq!(database.next().await, None);
}
