//! Loses the connection to the server in the middle of a query.

use std::time::{Duration, Instant};

use timora_core::{ConnectionOptions, ErrorKind, EventKind, QueryEvent, QueryRequest};

use crate::{Database, insert_many, observer, proxy::Proxy, server};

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
    insert_many(&observer(server).await, "dropped_waiting").await;
    let (proxy, options) = behind_proxy(server).await;
    let mut database = Database::on(&options, "dropped_waiting").await;

    // The slowest query without JavaScript: every pair of documents.
    let request = database.session.run_query(QueryRequest::new(
        "db.numbers.aggregate([{ $lookup: { from: \"numbers\", pipeline: [{ $match: { $expr: \
         { $lt: [{ $rand: {} }, 0] } } }], as: \"none\" } }, { $match: { none: 1 } }])",
    ));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let since = Instant::now();
    proxy.cut();
    let outcome = database.finish(&request).await;

    let error = outcome.error();
    assert_eq!(error.kind, ErrorKind::ConnectionLost, "{error:?}");
    assert!(since.elapsed() < Duration::from_secs(35));
    assert_eq!(database.next().await, None, "the session is over");

    proxy.restore();
    let mut database = Database::on(&options, "dropped_waiting").await;
    assert_eq!(database.json("db.numbers.find({}).limit(1)").await.len(), 1);
}

/// A result that is not complete must never look complete.
#[tokio::test]
async fn a_connection_that_drops_while_documents_arrive_keeps_them_and_is_an_error() {
    let Some(server) = server().await else { return };
    insert_many(&observer(server).await, "dropped_rows").await;
    let (proxy, options) = behind_proxy(server).await;
    let mut database = Database::on(&options, "dropped_rows").await;

    let mut query = QueryRequest::new("db.numbers.find({})");
    query.row_limit = usize::MAX;
    let request = database.session.run_query(query);
    loop {
        let event = database.next().await.unwrap();
        if matches!(event.kind, EventKind::Query(QueryEvent::Documents(_))) {
            break;
        }
    }
    proxy.cut();
    let outcome = database.finish(&request).await;
    let error = outcome.error();
    assert_eq!(error.kind, ErrorKind::ConnectionLost, "{error:?}");
    assert!(!outcome.documents().is_empty());
    assert_eq!(database.next().await, None);
}
