//! Values and results that would fill the memory.

use timora_core::{
    Answer, DEFAULT_VALUE_LIMIT, DriverError, FieldChange, QueryEvent, QueryRequest, RowChange,
    RowChanges, RowsRequest, Table, Value,
};

use super::{Database, container::server, text};

const DATABASE: &str = "large_values";

fn table(name: &str) -> Table {
    Table {
        schema: None,
        name: name.into(),
    }
}

async fn open() -> Option<Database> {
    let mut database = Database::open(server().await?).await.unwrap();
    database
        .rows("CREATE DATABASE IF NOT EXISTS large_values")
        .await;
    database.rows("USE large_values").await;
    Some(database)
}

fn read(name: &str, limit: usize) -> RowsRequest {
    RowsRequest {
        database: DATABASE.into(),
        table: table(name),
        limit,
        filter: None,
    }
}

#[tokio::test]
async fn a_long_value_is_cut_and_an_export_has_all_of_it() {
    let Some(mut database) = open().await else {
        return;
    };
    let sql = "SELECT repeat('é', 3000), UNHEX(REPEAT('00ff', 3000)), 'short'";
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
            cut(Value::Bytes([0, 255].repeat(501)[..1_001].to_vec())),
            text("short"),
        ]]
    );

    let sql = format!("SELECT repeat('x', {})", DEFAULT_VALUE_LIMIT + 1);
    assert!(matches!(
        database.rows(&sql).await.concat().as_slice(),
        [Value::Cut { size, .. }] if *size == DEFAULT_VALUE_LIMIT as u64 + 1
    ));
    let request = database
        .session
        .run_query(QueryRequest::complete(sql, 0, None));
    let rows = database.finish(&request).await.rows().concat();
    assert!(matches!(rows.as_slice(), [Value::Text(all)] if all.len() == DEFAULT_VALUE_LIMIT + 1));
}

#[tokio::test]
async fn a_result_ends_when_its_rows_are_too_large_together() {
    let Some(mut database) = open().await else {
        return;
    };
    let mut query = QueryRequest::new("SELECT REPEAT('x', 100000) FROM mysql.help_topic LIMIT 100");
    query.size_limit = 1_000_000;
    let request = database.session.run_query(query);
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(outcome.rows().len(), 9);
    assert!(outcome.output.contains(&QueryEvent::SizeLimitReached(9)));
}

#[tokio::test]
async fn a_value_that_was_cut_is_never_written_back() {
    let Some(mut database) = open().await else {
        return;
    };
    database
        .rows("CREATE TABLE large_edit (id int PRIMARY KEY, value longtext)")
        .await;
    database
        .rows("INSERT INTO large_edit VALUES (1, repeat('x', 3000000))")
        .await;
    let request = database.session.read_rows(read("large_edit", 200));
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
        database: DATABASE.into(),
        table: table("large_edit"),
        changes: vec![RowChange::Update {
            key: vec![("id".into(), Value::Int(1))],
            fields: vec![FieldChange {
                column: "value".into(),
                type_name: String::new(),
                before,
                after: Some("y".into()),
            }],
        }],
    });
    let Ok(Answer::Saved(saved)) = database.finish(&request).await.result else {
        panic!("no answer")
    };
    assert_eq!(saved.error, Some(DriverError::too_long_to_change()));
    let length = "SELECT length(value) FROM large_edit";
    assert_eq!(database.number(length).await, 3_000_000);
}

#[tokio::test]
async fn rows_to_edit_that_are_too_large_together_are_an_error() {
    let Some(mut database) = open().await else {
        return;
    };
    database
        .rows("CREATE TABLE large_rows (id int AUTO_INCREMENT PRIMARY KEY, value longtext)")
        .await;
    database
        .rows(
            "INSERT INTO large_rows (value) SELECT REPEAT('x', 2000000) FROM mysql.help_topic LIMIT 140",
        )
        .await;
    let request = database.session.read_rows(read("large_rows", 200));
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Err(DriverError::too_large_to_edit()));

    // The connection still works.
    let request = database.session.read_rows(read("large_rows", 1));
    let outcome = database.finish(&request).await;
    assert!(matches!(outcome.result, Ok(Answer::Rows(rows)) if rows.rows.len() == 1));
}
