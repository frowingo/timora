//! Values and results that would fill the memory.

use timora_core::{
    Answer, DriverError, FieldChange, QueryEvent, QueryRequest, RowChange, RowChanges, RowsRequest,
    Table, Value,
};

use super::{Database, text};

fn large() -> Table {
    Table {
        schema: None,
        name: "large".into(),
    }
}

fn read(limit: usize) -> RowsRequest {
    RowsRequest {
        database: "main".into(),
        table: large(),
        limit,
        filter: None,
    }
}

#[tokio::test]
async fn a_long_value_is_cut_and_an_export_has_all_of_it() {
    let mut database = Database::with("").await;
    let sql = "SELECT replace(hex(zeroblob(1500)), '0', 'é'), zeroblob(6000), 'short'";
    let mut query = QueryRequest::new(sql);
    query.value_limit = 1_001;
    let request = database.session.run_query(query);
    let cut = |start| Value::Cut {
        start: Box::new(start),
        size: 6_000,
    };
    // A character is never cut in two.
    assert_eq!(
        database.finish(&request).await.rows(),
        [vec![
            cut(text(&"é".repeat(500))),
            cut(Value::Bytes(vec![0; 1_001])),
            text("short"),
        ]]
    );
    let request = database
        .session
        .run_query(QueryRequest::complete(sql, 0, None));
    assert_eq!(
        database.finish(&request).await.rows(),
        [vec![
            text(&"é".repeat(3_000)),
            Value::Bytes(vec![0; 6_000]),
            text("short"),
        ]]
    );
}

/// Without a limit for what waits, the thread of SQLite would be far ahead.
#[tokio::test]
async fn a_result_ends_when_its_rows_are_too_large_together() {
    let mut database = Database::with("").await;
    let sql = "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) \
               SELECT zeroblob(20000000) FROM n";
    let mut query = QueryRequest::new(sql);
    query.value_limit = usize::MAX;
    query.size_limit = 50_000_000;
    let request = database.session.run_query(query);
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(outcome.rows().len(), 2);
    assert!(outcome.output.contains(&QueryEvent::SizeLimitReached(2)));
}

/// The thread of SQLite may be waiting for space just then.
#[tokio::test]
async fn a_result_with_large_rows_can_be_cancelled() {
    let mut database = Database::with("").await;
    let sql = "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) \
               SELECT zeroblob(5000000) FROM n";
    let request = database
        .session
        .run_query(QueryRequest::complete(sql, 0, None));
    // Nobody takes the rows meanwhile.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    request.cancel();
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Err(DriverError::cancelled()));
    assert_eq!(database.number("SELECT 1").await, 1);
}

#[tokio::test]
async fn a_value_that_was_cut_is_never_written_back() {
    let mut database = Database::with(
        "CREATE TABLE large (id INTEGER PRIMARY KEY, value BLOB); \
         INSERT INTO large VALUES (1, zeroblob(3000000))",
    )
    .await;
    let request = database.session.read_rows(read(200));
    let Ok(Answer::Rows(rows)) = database.finish(&request).await.result else {
        panic!("no rows")
    };
    let before = rows.rows[0][1].clone();
    assert!(matches!(
        before,
        Some(Value::Cut {
            size: 3_000_000,
            ..
        })
    ));
    let request = database.session.save_rows(RowChanges {
        database: "main".into(),
        table: large(),
        changes: vec![RowChange::Update {
            key: vec![("id".into(), Value::Int(1))],
            fields: vec![FieldChange {
                column: "value".into(),
                type_name: String::new(),
                before,
                after: Some("0x00".into()),
            }],
        }],
    });
    let Ok(Answer::Saved(saved)) = database.finish(&request).await.result else {
        panic!("no answer")
    };
    assert_eq!(saved.error, Some(DriverError::too_long_to_change()));
    let length = "SELECT length(value) FROM large";
    assert_eq!(database.number(length).await, 3_000_000);
}

#[tokio::test]
async fn rows_to_edit_that_are_too_large_together_are_an_error() {
    let mut database = Database::with(
        "CREATE TABLE large (id INTEGER PRIMARY KEY, value BLOB); \
         WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 140) \
         INSERT INTO large SELECT i, zeroblob(2000000) FROM n",
    )
    .await;
    let request = database.session.read_rows(read(200));
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Err(DriverError::too_large_to_edit()));
    let request = database.session.read_rows(read(1));
    let outcome = database.finish(&request).await;
    assert!(matches!(outcome.result, Ok(Answer::Rows(rows)) if rows.rows.len() == 1));
}
