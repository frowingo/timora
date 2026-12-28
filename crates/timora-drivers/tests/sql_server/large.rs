//! Values and results that are too large to load.

use timora_core::{
    Answer, Column, DEFAULT_VALUE_LIMIT, QueryEvent, QueryRequest, RowsRequest, Table, Value,
};

use super::{Database, server};

impl Database {
    async fn limited(&mut self, sql: &str, value_limit: usize) -> Vec<Value> {
        let mut query = QueryRequest::new(sql);
        query.value_limit = value_limit;
        let request = self.session.run_query(query);
        let outcome = self.finish(&request).await;
        assert_eq!(outcome.result, Ok(Answer::QueryDone), "{sql}");
        outcome.rows().remove(0)
    }
}

fn cut(start: Value, size: u64) -> Value {
    Value::Cut {
        start: Box::new(start),
        size,
    }
}

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

/// What follows such a value must still be read correctly.
#[tokio::test]
async fn only_the_start_of_a_long_value_is_loaded() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    let long = "SELECT 1, CAST('abcdefgh' AS varchar(max)), CAST(N'abcdefgh' AS nvarchar(max)), \
                CAST(0x0102030405060708 AS varbinary(max)), CAST('<a>bcdef</a>' AS xml), \
                CAST('abcdefgh' AS text), CAST(N'abcdefgh' AS ntext), \
                CAST(0x0102030405060708 AS image), CAST('abcd' AS varchar(max)), \
                CAST(NULL AS varchar(max)), 'end'";
    let row = database.limited(long, 6).await;
    let expected = [
        Value::Int(1),
        cut(text("abcdef"), 8),
        cut(text("abc"), 16),
        cut(Value::Bytes(vec![1, 2, 3, 4, 5, 6]), 8),
        cut(text("<a>"), 24),
        cut(text("abcdef"), 8),
        cut(text("abc"), 16),
        cut(Value::Bytes(vec![1, 2, 3, 4, 5, 6]), 8),
        text("abcd"),
        Value::Null,
        text("end"),
    ];
    // XML can begin with a byte order mark.
    let xml = |value: &Value| matches!(value, Value::Cut { start, .. } if matches!(&**start, Value::Text(text) if text.trim_start_matches('\u{feff}').starts_with("<a")));
    for (index, (value, expected)) in row.iter().zip(&expected).enumerate() {
        assert!(
            value == expected || index == 4 && xml(value),
            "{index}: {value:?}"
        );
    }
    assert_eq!(row.len(), expected.len());

    // The next query has its own limit.
    assert_eq!(
        database
            .rows("SELECT CAST('abcdefgh' AS varchar(max))")
            .await,
        [[text("abcdefgh")]]
    );
}

#[tokio::test]
async fn a_character_is_never_cut_in_half() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    // An emoji has four bytes in UTF-16.
    for (limit, start) in [(4, "ab"), (5, "ab"), (6, "ab"), (7, "ab"), (8, "ab😀")] {
        let sql = "SELECT CAST(N'ab😀cd' AS nvarchar(max))";
        assert_eq!(
            database.limited(sql, limit).await,
            [cut(text(start), 12)],
            "{limit}"
        );
    }
    // Japanese has two bytes for each of these in its code page.
    for (limit, start) in [(1, ""), (2, "日"), (3, "日")] {
        let sql = "SELECT CAST(N'日本' COLLATE Japanese_CI_AS AS varchar(max))";
        assert_eq!(
            database.limited(sql, limit).await,
            [cut(text(start), 4)],
            "{limit}"
        );
    }
}

#[tokio::test]
async fn by_default_ten_megabytes_of_a_value_are_loaded() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    let size = DEFAULT_VALUE_LIMIT + 1;
    let long = format!("SELECT REPLICATE(CAST('x' AS varchar(max)), {size}), 'end'");
    let rows = database.rows(&long).await;
    let [value, end] = rows[0].as_slice() else {
        panic!("not two values");
    };
    let Value::Cut { start, size: whole } = value else {
        panic!("the value is whole");
    };
    let is_right = matches!(&**start, Value::Text(text) if text.len() == DEFAULT_VALUE_LIMIT);
    assert!(is_right && *whole == size as u64);
    assert_eq!(*end, text("end"));

    // An export gets all of it.
    let request = database
        .session
        .run_query(QueryRequest::complete(&long, 0, None));
    let rows = database.finish(&request).await.rows();
    assert!(matches!(&rows[0][0], Value::Text(text) if text.len() == size));
}

/// The rows that follow are read, but not kept, and so are the results.
#[tokio::test]
async fn rows_that_are_too_large_together_end_the_result_and_not_the_query() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();

    let mut query = QueryRequest::new(
        "SELECT REPLICATE(CAST('x' AS varchar(max)), 100000) FROM GENERATE_SERIES(1, 100);
         PRINT 'end'",
    );
    query.size_limit = 1_000_000;
    let request = database.session.run_query(query);
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    assert_eq!(outcome.rows().len(), 9);
    assert!(outcome.output.contains(&QueryEvent::SizeLimitReached(9)));
    assert!(outcome.messages().contains(&super::info("end")));
}

#[tokio::test]
async fn cancelling_inside_a_long_value_keeps_the_session() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let session = database.number("SELECT CAST(@@SPID AS int)").await;

    let mut query =
        QueryRequest::new("SELECT 1; SELECT REPLICATE(CAST('x' AS varchar(max)), 100000000)");
    query.value_limit = 1_000;
    let request = database.session.run_query(query);
    let is_second = |event: &QueryEvent| {
        matches!(event, QueryEvent::TableStarted(columns) if columns == &[Column {
            name: String::new(),
            type_name: "varchar".into(),
        }])
    };
    loop {
        let event = database.next().await.unwrap();
        if matches!(&event.kind, timora_core::EventKind::Query(event) if is_second(event)) {
            break;
        }
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    request.cancel();
    database.finish(&request).await.error();
    assert_eq!(database.number("SELECT CAST(@@SPID AS int)").await, session);
}

#[tokio::test]
async fn a_long_value_is_cut_when_rows_are_read_to_edit_them() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database
        .rows(
            "CREATE TABLE tempdb.dbo.long (id int PRIMARY KEY, note varchar(max));
             INSERT tempdb.dbo.long VALUES (1, REPLICATE(CAST('x' AS varchar(max)), 3000000))",
        )
        .await;
    let request = database.session.read_rows(RowsRequest {
        database: "tempdb".into(),
        table: Table {
            schema: Some("dbo".into()),
            name: "long".into(),
        },
        limit: 200,
        filter: None,
    });
    let Ok(Answer::Rows(rows)) = database.finish(&request).await.result else {
        panic!("no rows");
    };
    assert!(matches!(
        rows.rows[0][1],
        Some(Value::Cut {
            size: 3_000_000,
            ..
        })
    ));
}
