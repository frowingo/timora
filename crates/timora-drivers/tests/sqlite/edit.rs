//! Reading rows to edit them, and writing the changes.

use timora_core::{
    Answer, Comparison, EditableRows, ErrorKind, FieldChange, Filter, RowChange, RowChanges,
    RowsRequest, Saved, Table, Value,
};

use super::{Database, text};

fn request(name: &str, filter: Option<(&str, Comparison, &str)>) -> RowsRequest {
    RowsRequest {
        database: "main".into(),
        table: Table {
            schema: None,
            name: name.into(),
        },
        limit: 200,
        filter: filter.map(|(column, comparison, value)| Filter {
            column: column.into(),
            comparison,
            value: value.into(),
        }),
    }
}

async fn read(
    database: &mut Database,
    name: &str,
    filter: Option<(&str, Comparison, &str)>,
) -> EditableRows {
    let request = database.session.read_rows(request(name, filter));
    match database.finish(&request).await.result {
        Ok(Answer::Rows(rows)) => rows,
        other => panic!("{other:?}"),
    }
}

async fn save(database: &mut Database, name: &str, changes: Vec<RowChange>) -> Saved {
    let request = database.session.save_rows(RowChanges {
        database: "main".into(),
        table: request(name, None).table,
        changes,
    });
    match database.finish(&request).await.result {
        Ok(Answer::Saved(saved)) => saved,
        other => panic!("{other:?}"),
    }
}

fn field(column: &str, before: Option<Value>, after: Option<&str>) -> FieldChange {
    FieldChange {
        column: column.into(),
        type_name: String::new(),
        before,
        after: after.map(str::to_owned),
    }
}

/// Changes one field of the row with this id.
fn update(id: i64, column: &str, before: Value, after: Option<&str>) -> RowChange {
    RowChange::Update {
        key: vec![("id".into(), Value::Int(id))],
        fields: vec![field(column, Some(before), after)],
    }
}

/// Deletes a row as it was read.
fn delete(rows: &EditableRows, row: usize) -> RowChange {
    let values = rows.columns.iter().zip(&rows.rows[row]);
    let values = values
        .filter_map(|(column, value)| Some((column.is_key, (column.name.clone(), value.clone()?))));
    let (key, before): (Vec<_>, Vec<_>) = values.partition(|(is_key, _)| *is_key);
    let named = |values: Vec<(bool, (String, Value))>| values.into_iter().map(|(_, v)| v).collect();
    RowChange::Delete {
        key: named(key),
        before: named(before),
    }
}

#[tokio::test]
async fn what_was_typed_becomes_a_value_of_the_column() {
    // Type, value before, what is typed, value after or a part of the error.
    let cases = [
        (
            "INTEGER",
            "1",
            "-9007199254740993",
            Ok(Value::Int(-9_007_199_254_740_993)),
        ),
        ("INTEGER", "1", "1e3", Ok(Value::Int(1_000))),
        ("INTEGER", "1", "five", Err("needs a number")),
        ("INTEGER", "1", "nan", Err("needs a number")),
        ("INTEGER", "1", "99999999999999999999", Err("64 bits")),
        ("INTEGER", "1", " ", Err("needs a value")),
        ("INTEGER", "'five'", "six", Ok(text("six"))),
        ("REAL", "0.1", "2", Ok(Value::Float(2.0))),
        ("DECIMAL(10, 2)", "1.5", "22.25", Ok(Value::Float(22.25))),
        ("BOOLEAN", "0", "true", Ok(Value::Int(1))),
        ("BOOLEAN", "0", "maybe", Err("needs a number")),
        ("DATE", "'2024-01-01'", "2024-12-05", Ok(text("2024-12-05"))),
        (
            "VARCHAR(5)",
            "'O''Neil'",
            "x' OR 1=1 --",
            Ok(text("x' OR 1=1 --")),
        ),
        ("TEXT", "'5'", "007", Ok(text("007"))),
        ("TEXT", "'a'", "", Ok(text(""))),
        ("BLOB", "x'01'", "0x00ff", Ok(Value::Bytes(vec![0, 255]))),
        ("BLOB", "x'01'", "0x0", Err("needs bytes")),
        ("BLOB", "x'01'", "00FF", Err("needs bytes")),
        ("", "5", "6", Ok(Value::Int(6))),
        ("", "'5'", "6", Ok(text("6"))),
        ("", "x'01'", "0x02", Ok(Value::Bytes(vec![2]))),
    ];
    let columns = cases.iter().enumerate();
    let columns =
        columns.map(|(index, (kind, value, ..))| format!(", c{index} {kind} DEFAULT {value}"));
    let columns: String = columns.collect();
    let mut database = Database::with(&format!(
        "CREATE TABLE a (id INTEGER PRIMARY KEY{columns}); INSERT INTO a DEFAULT VALUES"
    ))
    .await;
    for (index, (kind, _, typed, expected)) in cases.into_iter().enumerate() {
        let column = format!("c{index}");
        let before = read(&mut database, "a", None).await.rows[0][index + 1].clone();
        let change = update(1, &column, before.unwrap(), Some(typed));
        let saved = save(&mut database, "a", vec![change]).await;
        match expected {
            Ok(value) => {
                assert_eq!(saved.error, None, "{kind} {typed}");
                let after = read(&mut database, "a", None).await.rows[0][index + 1].clone();
                assert_eq!(after, Some(value), "{kind} {typed}");
            }
            Err(part) => {
                let error = saved.error.expect(typed);
                assert!(error.message.contains(part), "{kind} {typed}: {error}");
            }
        }
    }
}

#[tokio::test]
async fn a_filter_chooses_the_rows() {
    let mut database = Database::with(
        "CREATE TABLE a (id INTEGER PRIMARY KEY, name TEXT, any); \
         INSERT INTO a VALUES (3, 'c 50%', 7), (1, 'a', '7'), (2, NULL, x'07')",
    )
    .await;
    use Comparison as C;
    for (filter, expected) in [
        (None, &[1, 2, 3][..]),
        (Some(("id", C::Equal, "2")), &[2]),
        (Some(("id", C::NotEqual, "2")), &[1, 3]),
        (Some(("id", C::Less, "2")), &[1]),
        (Some(("id", C::LessOrEqual, "2")), &[1, 2]),
        (Some(("id", C::Greater, "2")), &[3]),
        (Some(("id", C::GreaterOrEqual, "2")), &[2, 3]),
        (Some(("id", C::Contains, "3")), &[3]),
        (Some(("name", C::Contains, "0%")), &[3]),
        (Some(("name", C::Contains, "' OR 1=1 --")), &[]),
        (Some(("name", C::IsNull, "")), &[2]),
        (Some(("name", C::IsNotNull, "")), &[1, 3]),
        (Some(("any", C::Equal, "7")), &[3]),
        (Some(("any", C::Equal, "0x07")), &[2]),
    ] {
        let mut ids: Vec<_> = read(&mut database, "a", filter).await.rows;
        ids.sort_by_key(|row| match row[0] {
            Some(Value::Int(id)) => id,
            _ => 0,
        });
        let expected: Vec<_> = expected.iter().map(|id| Some(Value::Int(*id))).collect();
        let ids: Vec<_> = ids.into_iter().map(|row| row[0].clone()).collect();
        assert_eq!(ids, expected, "{filter:?}");
    }
    let wrong = request("a", Some(("id", C::Equal, "two")));
    let wrong = database.session.read_rows(wrong);
    assert_eq!(
        database.finish(&wrong).await.error().kind,
        ErrorKind::Server
    );
}

#[tokio::test]
async fn changes_are_saved_together_or_not_at_all() {
    let mut database = Database::with(
        "CREATE TABLE parent (id INTEGER PRIMARY KEY);
         CREATE TABLE a (id INTEGER PRIMARY KEY, name TEXT COLLATE NOCASE CHECK (length(name) < 5),
             stock INT NOT NULL DEFAULT 7, parent REFERENCES parent DEFERRABLE INITIALLY DEFERRED,
             twice AS (stock * 2));
         INSERT INTO a (id, name) VALUES (1, 'a'), (2, 'b')",
    )
    .await;
    let first = || update(1, "name", text("a"), Some("new"));
    let insert = |fields| RowChange::Insert { fields };
    for (second, expected) in [
        (update(2, "name", text("B"), Some("x")), "Somebody else"),
        (update(9, "name", text("b"), Some("x")), "Somebody else"),
        (update(2, "name", text("b"), Some("too long")), "CHECK"),
        (update(2, "stock", Value::Int(7), None), "NOT NULL"),
        (update(2, "parent", Value::Null, Some("5")), "FOREIGN KEY"),
        (
            update(2, "twice", Value::Int(14), Some("5")),
            "cannot be changed",
        ),
        (update(2, "gone", Value::Null, Some("5")), "no longer has"),
        (insert(vec![field("id", None, Some("1"))]), "UNIQUE"),
        (
            RowChange::Update {
                key: Vec::new(),
                fields: vec![field("name", None, Some("all"))],
            },
            "key of this table",
        ),
    ] {
        let saved = save(&mut database, "a", vec![first(), second]).await;
        assert_eq!(saved.count, 0);
        let error = saved.error.expect(expected);
        assert!(error.message.contains(expected), "{error}");
        let changed = "SELECT count(*) FROM a WHERE name = 'new'";
        assert_eq!(database.number(changed).await, 0, "{expected}");
    }

    let changes = vec![
        first(),
        update(2, "name", text("b"), None),
        insert(vec![field("name", None, Some("c"))]),
        insert(Vec::new()),
    ];
    let saved = save(&mut database, "a", changes).await;
    assert_eq!((saved.count, saved.error), (4, None));
    assert_eq!(
        database.rows("SELECT id, name, stock FROM a").await,
        [
            [Value::Int(1), text("new"), Value::Int(7)],
            [Value::Int(2), Value::Null, Value::Int(7)],
            [Value::Int(3), text("c"), Value::Int(7)],
            [Value::Int(4), Value::Null, Value::Int(7)],
        ]
    );
}

#[tokio::test]
async fn a_row_needs_a_key() {
    let mut database = Database::with(
        "CREATE TABLE none (a, b UNIQUE); INSERT INTO none VALUES (1, 2);
         CREATE TABLE by_index (a TEXT NOT NULL, b INT NOT NULL, c);
         CREATE UNIQUE INDEX some ON by_index (c) WHERE c > 1;
         CREATE UNIQUE INDEX both ON by_index (a, b);
         INSERT INTO by_index VALUES ('x', 1, 1), ('x', 2, 1);
         CREATE TABLE nulls (id TEXT PRIMARY KEY, b); INSERT INTO nulls VALUES (NULL, 1), (NULL, 1)",
    )
    .await;
    let rows = read(&mut database, "none", None).await;
    assert!(rows.read_only.is_some());

    let rows = read(&mut database, "by_index", None).await;
    assert_eq!(rows.read_only, None);
    let keys: Vec<_> = rows.columns.iter().map(|column| column.is_key).collect();
    assert_eq!(keys, [true, true, false]);
    let change = |key: Vec<(String, Value)>, column: &str| RowChange::Update {
        key,
        fields: vec![field(column, Some(Value::Int(1)), Some("5"))],
    };
    let key = vec![("a".into(), text("x")), ("b".into(), Value::Int(2))];
    let saved = save(&mut database, "by_index", vec![change(key, "c")]).await;
    assert_eq!(saved.error, None);
    assert_eq!(database.number("SELECT sum(c) FROM by_index").await, 6);

    // SQLite allows this in a primary key, so the key stands for two rows.
    let key = vec![("id".into(), Value::Null)];
    let saved = save(&mut database, "nulls", vec![change(key, "b")]).await;
    assert_eq!(saved.count, 0);
    assert_eq!(database.number("SELECT sum(b) FROM nulls").await, 2);
}

#[tokio::test]
async fn rows_are_deleted_together_or_not_at_all() {
    let mut database = Database::with(
        "CREATE TABLE parent (id INTEGER PRIMARY KEY); \
         CREATE TABLE child (parent INTEGER REFERENCES parent (id)); \
         INSERT INTO parent VALUES (1), (2), (3); INSERT INTO child VALUES (2)",
    )
    .await;
    let rows = read(&mut database, "parent", None).await;
    // Another table needs the second one.
    let both = vec![delete(&rows, 0), delete(&rows, 1)];
    let saved = save(&mut database, "parent", both).await;
    assert!(saved.count == 0 && saved.error.is_some(), "{saved:?}");
    let rows = read(&mut database, "parent", None).await;
    assert_eq!(rows.rows.len(), 3);

    let others = vec![delete(&rows, 0), delete(&rows, 2)];
    let saved = save(&mut database, "parent", others).await;
    assert_eq!((saved.count, saved.error), (2, None));
    let left = read(&mut database, "parent", None).await.rows;
    assert_eq!(left, [[Some(Value::Int(2))]]);
    // It is gone by now.
    let saved = save(&mut database, "parent", vec![delete(&rows, 0)]).await;
    let message = saved.error.unwrap().message;
    assert!(message.contains("Somebody else"), "{message}");
    let without_key = RowChange::Delete {
        key: Vec::new(),
        before: Vec::new(),
    };
    let saved = save(&mut database, "parent", vec![without_key]).await;
    let message = saved.error.unwrap().message;
    assert!(message.contains("key of this table"), "{message}");
}

#[tokio::test]
async fn a_row_is_deleted_only_as_it_was_read() {
    let mut database = Database::with(
        "CREATE TABLE a (id INTEGER PRIMARY KEY, b TEXT COLLATE NOCASE, c REAL, d BLOB, e); \
         INSERT INTO a VALUES (1, 'x', 0.1, x'00ff', NULL)",
    )
    .await;
    let rows = read(&mut database, "a", None).await;
    database.run("UPDATE a SET b = 'X'").await;
    let saved = save(&mut database, "a", vec![delete(&rows, 0)]).await;
    assert!(saved.error.unwrap().message.contains("Somebody else"));
    let rows = read(&mut database, "a", None).await;
    let saved = save(&mut database, "a", vec![delete(&rows, 0)]).await;
    assert_eq!((saved.count, saved.error), (1, None));
    assert!(read(&mut database, "a", None).await.rows.is_empty());
}
