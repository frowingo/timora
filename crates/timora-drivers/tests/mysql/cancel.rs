//! Proves that cancelling stops the work on the server.
//!
//! A second connection watches what the server itself reports, so a client that only stops
//! waiting does not pass.

use std::time::{Duration, Instant};

use timora_core::{ErrorKind, EventKind, QueryEvent, QueryRequest};
use tokio::time::sleep;

use super::{Database, ENDLESS, server};

const ID: &str = "SELECT CONNECTION_ID()";

impl Database {
    /// Whether the server is working on a request of this session.
    async fn is_running(&mut self, id: i64) -> bool {
        let sql = format!(
            "SELECT COUNT(*) FROM performance_schema.processlist \
             WHERE id = {id} AND command = 'Query'"
        );
        self.number(&sql).await > 0
    }

    async fn wait_until_running(&mut self, id: i64) {
        let since = Instant::now();
        while !self.is_running(id).await {
            assert!(since.elapsed() < Duration::from_secs(10), "{id} never ran");
            sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn cancelling_ends_the_statement_and_keeps_the_session() {
    let Some(server) = server().await else { return };
    let mut watcher = Database::open(server).await.unwrap();
    let mut database = Database::open(server).await.unwrap();
    let id = database.number(ID).await;
    database
        .run(
            "CREATE DATABASE kept; USE kept; CREATE TABLE a (id int);
             CREATE TEMPORARY TABLE t (id int); START TRANSACTION; INSERT INTO a VALUES (1)",
        )
        .await;

    for query in ["DO SLEEP(60); INSERT INTO a VALUES (2)", ENDLESS] {
        let request = database.session.run_query(QueryRequest::new(query));
        watcher.wait_until_running(id).await;
        let since = Instant::now();
        request.cancel();
        let outcome = database.finish(&request).await;
        assert_eq!(outcome.error().kind, ErrorKind::Cancelled);
        assert!(since.elapsed() < Duration::from_secs(3), "{query}");
        assert!(!watcher.is_running(id).await);
    }

    assert_eq!(database.number(ID).await, id);
    assert_eq!(database.number("SELECT COUNT(*) FROM t").await, 0);
    // The transaction is still open.
    assert_eq!(database.number("SELECT MAX(id) FROM a").await, 1);
    assert_eq!(watcher.number("SELECT COUNT(*) FROM kept.a").await, 0);
}

#[tokio::test]
async fn cancelling_stops_a_program_from_making_changes() {
    let Some(server) = server().await else { return };
    let mut watcher = Database::open(server).await.unwrap();
    let mut database = Database::open(server).await.unwrap();
    database
        .run(
            "CREATE DATABASE changes; USE changes; CREATE TABLE a (id int);
             CREATE PROCEDURE p() BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION BEGIN END;
             WHILE TRUE DO INSERT INTO a VALUES (1); END WHILE; END",
        )
        .await;
    let request = database.session.run_query(QueryRequest::new("CALL p()"));
    let count = "SELECT COUNT(*) FROM changes.a";
    while watcher.number(count).await < 10 {
        sleep(Duration::from_millis(20)).await;
    }
    request.cancel();
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Cancelled);
    let rows = watcher.number(count).await;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(watcher.number(count).await, rows);
}

/// Repeated, because it depends on how far the response has been read.
#[tokio::test]
async fn cancelling_while_rows_arrive_keeps_the_session() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let id = database.number(ID).await;
    for round in 0..20 {
        let mut query = QueryRequest::new(ENDLESS);
        // Both below and above the row limit.
        query.row_limit = if round % 2 == 0 { 1_000 } else { usize::MAX };
        let request = database.session.run_query(query);
        loop {
            let event = database.next().await.unwrap();
            if matches!(event.kind, EventKind::Query(QueryEvent::Rows(_))) {
                break;
            }
        }
        sleep(Duration::from_millis(round * 5)).await;
        request.cancel();
        let outcome = database.finish(&request).await;
        assert_eq!(outcome.error().kind, ErrorKind::Cancelled, "round {round}");
        assert_eq!(database.number(ID).await, id, "round {round}");
    }
}

/// Cancelling races with the end of the query. Whoever wins, the next request gets its own
/// answer: `KILL QUERY` can come late and would stop that one.
#[tokio::test]
async fn cancelling_a_query_that_is_just_ending_never_harms_the_next() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    for round in 0..40_i64 {
        let request = database
            .session
            .run_query(QueryRequest::new("DO SLEEP(0.03); SELECT -1"));
        sleep(Duration::from_millis(u64::try_from(round).unwrap())).await;
        request.cancel();
        database.finish(&request).await;
        assert_eq!(database.number(&format!("SELECT {round}")).await, round);
    }
}
