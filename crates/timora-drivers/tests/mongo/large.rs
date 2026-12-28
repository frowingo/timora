//! Documents that are too large together. One is never larger than 16 MB, which is the
//! limit of the server.

use bson::{Document as BsonDocument, doc};
use timora_core::{Answer, DriverError, QueryEvent, QueryRequest, RowsRequest, Table};

use crate::{Database, observer, server};

#[tokio::test]
async fn a_result_ends_when_its_documents_are_too_large_together() {
    let Some(server) = server().await else { return };
    let texts = observer(server).await.database("large").collection("texts");
    let documents = (0..40).map(|id| doc! { "_id": id, "text": "x".repeat(1_000_000) });
    texts.insert_many(documents).await.unwrap();
    let mut database = Database::on(server, "large").await;

    let mut query = QueryRequest::new("db.texts.find({})");
    query.size_limit = 10_000_000;
    let request = database.session.run_query(query);
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(outcome.documents().len(), 9);
    assert!(outcome.output.contains(&QueryEvent::SizeLimitReached(9)));

    // An export has all of them, in batches that are not too large either.
    let query = QueryRequest::complete("db.texts.find({})", 0, None);
    let request = database.session.run_query(query);
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.documents().len(), 40);
    let largest = outcome.output.iter().filter_map(|event| match event {
        QueryEvent::Documents(documents) => Some(documents.len()),
        _ => None,
    });
    assert!(largest.max() <= Some(5));
}

/// Many small values take much more memory than on the server.
#[tokio::test]
async fn rows_to_edit_that_are_too_large_together_are_an_error() {
    let Some(server) = server().await else { return };
    let lists = observer(server).await.database("lists");
    let lists = lists.collection::<BsonDocument>("lists");
    let documents = (0..12).map(|id| doc! { "_id": id, "list": vec![1; 500_000] });
    for document in documents {
        lists.insert_one(document).await.unwrap();
    }
    let mut database = Database::on(server, "lists").await;
    let read = |limit| RowsRequest {
        database: "lists".into(),
        table: Table {
            schema: None,
            name: "lists".into(),
        },
        limit,
        filter: None,
    };
    let request = database.session.read_rows(read(12));
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Err(DriverError::too_large_to_edit()));

    // The connection still works.
    let request = database.session.read_rows(read(1));
    let outcome = database.finish(&request).await;
    assert!(matches!(outcome.result, Ok(Answer::Rows(rows)) if rows.rows.len() == 1));
}
