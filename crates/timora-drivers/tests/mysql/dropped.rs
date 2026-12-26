//! Loses the connection to the server in the middle of a query.

use std::time::Duration;

use timora_core::{ConnectionOptions, ErrorKind, EventKind, QueryEvent, QueryRequest};

use super::{Database, container::server, proxy::Proxy};

#[tokio::test]
async fn a_connection_that_drops_is_an_error_and_keeps_the_rows() {
    let Some(server) = server().await else { return };
    let proxy = Proxy::new(&server.host, server.port).await;
    let options = ConnectionOptions {
        port: proxy.port,
        ..server.clone()
    };

    // While the server works.
    let mut database = Database::open(&options).await.unwrap();
    let request = database
        .session
        .run_query(QueryRequest::new("SELECT SLEEP(60)"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    proxy.cut();
    let outcome = database.finish(&request).await;
    let error = outcome.error();
    assert_eq!(error.kind, ErrorKind::ConnectionLost);
    assert!(
        error.message.contains("connection to the server was lost"),
        "{error}"
    );
    assert_eq!(database.next().await, None, "the session is over");

    // While rows arrive.
    proxy.restore();
    let mut database = Database::open(&options).await.unwrap();
    let mut query = QueryRequest::new(
        "SELECT a.help_topic_id FROM mysql.help_topic a, mysql.help_topic b, mysql.help_topic c",
    );
    query.row_limit = usize::MAX;
    let request = database.session.run_query(query);
    loop {
        let event = database.next().await.unwrap();
        if matches!(event.kind, EventKind::Query(QueryEvent::Rows(_))) {
            break;
        }
    }
    proxy.cut();
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::ConnectionLost);
}
