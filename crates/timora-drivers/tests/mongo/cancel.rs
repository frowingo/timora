//! Shows that cancelling reaches the server. What the server does is looked up
//! by a client of its own.

use std::time::Duration;

use bson::{Document as BsonDocument, doc};
use futures_util::TryStreamExt as _;
use mongodb::Client;
use timora_core::{ConnectionOptions, ErrorKind, EventKind, QueryEvent, QueryRequest};
use tokio::time::{Instant, sleep};

use crate::{Database, insert_many, observer, server};

/// What the server runs now on this database.
async fn running(observer: &Client, database: &str) -> usize {
    let stages = [
        doc! { "$currentOp": { "allUsers": true, "idleCursors": true } },
        doc! { "$match": { "ns": { "$regex": format!("^{database}\\.") } } },
    ];
    let operations = observer.database("admin").aggregate(stages).await.unwrap();
    let operations: Vec<BsonDocument> = operations.try_collect().await.unwrap();
    operations.len()
}

async fn wait_until_running(observer: &Client, database: &str) {
    let started = Instant::now();
    while running(observer, database).await == 0 {
        assert!(started.elapsed() < Duration::from_secs(20), "never started");
        sleep(Duration::from_millis(50)).await;
    }
}

async fn wait_until_gone(observer: &Client, database: &str) {
    let started = Instant::now();
    while running(observer, database).await > 0 {
        assert!(started.elapsed() < Duration::from_secs(10), "still running");
        sleep(Duration::from_millis(50)).await;
    }
}

async fn prepared(server: &ConnectionOptions, name: &str) -> (Client, Database) {
    let observer = observer(server).await;
    insert_many(&observer, name).await;
    (observer, Database::on(server, name).await)
}

#[tokio::test]
async fn cancelling_stops_every_kind_of_query_on_the_server() {
    let Some(server) = server().await else { return };
    let (observer, mut database) = prepared(server, "cancel_all").await;

    // Each would take more than an hour, and returns nothing before.
    let slow = "{ $where: 'sleep(100) || false' }";
    // `$where` does not work in a pipeline, which counting is as well.
    let slow_function = "{ $expr: { $function: { body: 'function() { sleep(100) }', \
                         args: [], lang: 'js' } } }";
    for query in [
        format!("find({slow})"),
        format!("findOne({slow})"),
        format!("countDocuments({slow_function})"),
        format!("distinct('odd', {slow})"),
        format!("aggregate([{{ $match: {slow_function} }}, {{ $sort: {{ odd: 1 }} }}])"),
    ] {
        let request = format!("db.numbers.{query}");
        let request = database.session.run_query(QueryRequest::new(request));
        wait_until_running(&observer, "cancel_all").await;

        let cancelled = Instant::now();
        request.cancel();
        let outcome = database.finish(&request).await;

        assert_eq!(outcome.error().kind, ErrorKind::Cancelled, "{query}");
        // It has ended by the time we say so, and not at some time later.
        assert_eq!(running(&observer, "cancel_all").await, 0, "{query}");
        assert!(cancelled.elapsed() < Duration::from_secs(4), "{query}");
        // The connection still works.
        let left = database.json("db.numbers.find({ _id: 5 })").await;
        assert_eq!(left, [r#"{"_id": 5, "odd": true}"#]);
    }
}

#[tokio::test]
async fn cancelling_between_documents_leaves_no_cursor() {
    let Some(server) = server().await else { return };
    let (observer, mut database) = prepared(server, "cancel_reading").await;

    let request = QueryRequest::complete("db.numbers.find()", 0, None);
    let request = database.session.run_query(request);
    let mut documents = 0;
    while documents <= 5_000 {
        if let EventKind::Query(QueryEvent::Documents(batch)) = database.next().await.unwrap().kind
        {
            documents += batch.len();
        }
    }
    request.cancel();
    let outcome = database.finish(&request).await;

    assert_eq!(outcome.error().kind, ErrorKind::Cancelled);
    // The server needs a moment to forget a cursor it has marked.
    wait_until_gone(&observer, "cancel_reading").await;
}

#[tokio::test]
async fn closing_the_session_stops_the_query() {
    let Some(server) = server().await else { return };
    let (observer, database) = prepared(server, "cancel_close").await;

    let query = "db.numbers.find({ $where: 'sleep(100) || false' })";
    let request = database.session.run_query(QueryRequest::new(query));
    wait_until_running(&observer, "cancel_close").await;
    drop((request, database.session));

    wait_until_gone(&observer, "cancel_close").await;
}
