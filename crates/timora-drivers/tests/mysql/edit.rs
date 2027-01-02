//! Reading rows to edit them, and writing the changes.

use timora_core::{
    Answer, Comparison, ConnectionOptions, EditableRows, ErrorKind, FieldChange, Filter, RowChange,
    RowChanges, RowsRequest, Saved, Table, Value,
};

use super::{Database, container::server, text};

fn table(name: &str) -> Table {
    Table {
        schema: None,
        name: name.into(),
    }
}

async fn open(server: &ConnectionOptions) -> Database {
    let mut database = Database::open(server).await.unwrap();
    database.run("CREATE DATABASE IF NOT EXISTS edit").await;
    database
}

async fn read(database: &mut Database, name: &str, filter: Option<Filter>) -> EditableRows {
    let request = database.session.read_rows(RowsRequest {
        database: "edit".into(),
        table: table(name),
        limit: 200,
        filter,
    });
    match database.finish(&request).await.result {
        Ok(Answer::Rows(rows)) => rows,
        other => panic!("{other:?}"),
    }
}

async fn save(database: &mut Database, name: &str, changes: Vec<RowChange>) -> Saved {
    let request = database.session.save_rows(RowChanges {
        database: "edit".into(),
        table: table(name),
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

fn message(saved: &Saved) -> &str {
    assert_eq!(saved.count, 0);
    &saved.error.as_ref().expect("saved").message
}

#[tokio::test]
async fn every_type_can_be_changed_to_what_was_typed() {
    let Some(server) = server().await else { return };
    let mut database = open(server).await;
    let date = |text: &str| Value::DateTime(text.into());
    let types = [
        ("bit(1)", "1", "false", Value::Bool(false)),
        ("bit(9)", "1", "300", Value::Int(300)),
        ("tinyint", "1", "-7", Value::Int(-7)),
        (
            "bigint unsigned",
            "1",
            "18446744073709551615",
            Value::Decimal("18446744073709551615".into()),
        ),
        ("float", "0.1", "2.5", Value::Float(2.5)),
        ("double", "0.1", "1.5e10", Value::Float(1.5e10)),
        (
            "decimal(10, 3)",
            "1.5",
            "22.125",
            Value::Decimal("22.125".into()),
        ),
        ("date", "'2024-03-01'", "2024-12-05", date("2024-12-05")),
        ("time(3)", "'10:00'", "11:12:13.123", date("11:12:13.123")),
        (
            "datetime(6)",
            "'2024-03-01'",
            "2024-12-05 10:11:12.123456",
            date("2024-12-05 10:11:12.123456"),
        ),
        (
            "timestamp",
            "'2024-03-01'",
            "2024-12-05 10:11:12",
            date("2024-12-05 10:11:12"),
        ),
        ("year", "2024", "1999", Value::Int(1999)),
        ("binary(2)", "'a'", "0x00FF", Value::Bytes(vec![0, 255])),
        ("varbinary(10)", "'a'", "0x", Value::Bytes(Vec::new())),
        ("char(3)", "'abc'", "xyz", text("xyz")),
        (
            "varchar(20)",
            "'O''Neil\\\\'",
            "x' OR 1=1 -- \\",
            text("x' OR 1=1 -- \\"),
        ),
        (
            "varchar(20) CHARACTER SET latin5",
            "'ışık'",
            "Çiğdem",
            text("Çiğdem"),
        ),
        ("varchar(200)", "'😀'", "a\\'\n😀", text("a\\'\n😀")),
        ("enum('a', 'b')", "'a'", "b", text("b")),
        (
            "json",
            "'[1]'",
            "{\"a\": \"\\\\\"}",
            text("{\"a\": \"\\\\\"}"),
        ),
    ];
    let columns = types.iter().enumerate();
    let columns: Vec<_> = columns
        .map(|(index, (name, ..))| format!("c{index} {name}"))
        .collect();
    let values: Vec<_> = types.iter().map(|(_, value, ..)| *value).collect();
    let create = format!(
        "CREATE TABLE edit.every_type (id int AUTO_INCREMENT PRIMARY KEY, {}, \
         doubled int AS (c2 * 2)); INSERT INTO edit.every_type VALUES (1, {}, DEFAULT)",
        columns.join(", "),
        values.join(", ")
    );
    assert_eq!(database.run(&create).await.result, Ok(Answer::QueryDone));

    let rows = read(&mut database, "every_type", None).await;
    assert_eq!(rows.read_only, None);
    assert!(rows.columns[0].is_key);
    assert!(!rows.columns.last().unwrap().can_update);
    // A row is found again by each of its old values, and by all together.
    let fields = types.iter().enumerate().map(|(index, (_, _, after, _))| {
        let before = rows.rows[0][index + 1].clone();
        field(&format!("c{index}"), before, Some(after))
    });
    let change = RowChange::Update {
        key: vec![("id".into(), Value::Int(1))],
        fields: fields.collect(),
    };
    let saved = save(&mut database, "every_type", vec![change]).await;
    assert_eq!((saved.count, saved.error), (1, None));

    let rows = read(&mut database, "every_type", None).await;
    for (value, (name, _, _, expected)) in rows.rows[0][1..].iter().zip(&types) {
        assert_eq!(value.as_ref(), Some(expected), "{name}");
    }
    // And each can be a filter.
    for (index, (name, _, after, _)) in types.iter().enumerate() {
        let filter = Filter {
            column: format!("c{index}"),
            comparison: Comparison::Equal,
            value: (*after).into(),
        };
        let found = read(&mut database, "every_type", Some(filter)).await;
        assert_eq!(found.rows.len(), 1, "{name}");
    }

    // It is deleted only as it was read, and each value is compared.
    let rows = read(&mut database, "every_type", None).await;
    let delete = delete(&rows, 0);
    database.run("UPDATE edit.every_type SET c0 = 1").await;
    let saved = save(&mut database, "every_type", vec![delete]).await;
    assert!(message(&saved).contains("Somebody else"), "{saved:?}");
    let rows = read(&mut database, "every_type", None).await;
    let saved = save(&mut database, "every_type", vec![self::delete(&rows, 0)]).await;
    assert_eq!((saved.count, saved.error), (1, None));
    let rows = read(&mut database, "every_type", None).await;
    assert!(rows.rows.is_empty());
}

#[tokio::test]
async fn a_filter_chooses_the_rows() {
    let Some(server) = server().await else { return };
    let mut database = open(server).await;
    let create = "CREATE TABLE edit.filtered (id int PRIMARY KEY, name varchar(20)); \
                  INSERT INTO edit.filtered VALUES (3, 'c 50%'), (1, 'a'), (2, NULL)";
    assert_eq!(database.run(create).await.result, Ok(Answer::QueryDone));
    let ids = |rows: EditableRows| -> Vec<i64> {
        let ids = rows.rows.iter().map(|row| match row[0] {
            Some(Value::Int(id)) => id,
            _ => 0,
        });
        ids.collect()
    };
    assert_eq!(ids(read(&mut database, "filtered", None).await), [1, 2, 3]);
    use Comparison as C;
    for (column, comparison, value, expected) in [
        ("id", C::Equal, "2", &[2][..]),
        ("id", C::NotEqual, "2", &[1, 3]),
        ("id", C::Less, "2", &[1]),
        ("id", C::LessOrEqual, "2", &[1, 2]),
        ("id", C::Greater, "2", &[3]),
        ("id", C::GreaterOrEqual, "2", &[2, 3]),
        ("id", C::Contains, "3", &[3]),
        ("name", C::Equal, "A", &[1]),
        ("name", C::Contains, "0%", &[3]),
        ("name", C::Contains, "' OR 1=1 --", &[]),
        ("name", C::IsNull, "", &[2]),
        ("name", C::IsNotNull, "", &[1, 3]),
    ] {
        let filter = Filter {
            column: column.into(),
            comparison,
            value: value.into(),
        };
        let mut found = ids(read(&mut database, "filtered", Some(filter)).await);
        found.sort_unstable();
        assert_eq!(found, expected, "{column} {comparison:?} {value}");
    }
    let request = database.session.read_rows(RowsRequest {
        database: "edit".into(),
        table: table("filtered"),
        limit: 200,
        filter: Some(Filter {
            column: "id".into(),
            comparison: C::Equal,
            value: "two".into(),
        }),
    });
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Server);
}

#[tokio::test]
async fn changes_are_saved_together_or_not_at_all() {
    let Some(server) = server().await else { return };
    let mut database = open(server).await;
    // A session that would cut what is too long.
    let create = "SET SESSION sql_mode = 'ANSI_QUOTES'; \
                  CREATE TABLE edit.saved (id int PRIMARY KEY, name varchar(5), \
                  stock int NOT NULL DEFAULT 7); \
                  INSERT INTO edit.saved (id, name) VALUES (1, 'a'), (2, 'b')";
    assert_eq!(database.run(create).await.result, Ok(Answer::QueryDone));

    let first = || update(1, "name", text("a"), Some("new"));
    let insert = |fields| RowChange::Insert { fields };
    for (second, expected) in [
        (update(2, "name", text("old"), Some("x")), "Somebody else"),
        (update(2, "name", text("B"), Some("x")), "Somebody else"),
        (update(9, "name", text("b"), Some("x")), "Somebody else"),
        (update(2, "name", text("b"), Some("too long")), "too long"),
        (update(2, "stock", Value::Int(7), None), "null"),
        (
            update(2, "stock", Value::Int(7), Some(" ")),
            "needs a value",
        ),
        (update(2, "stock", Value::Int(7), Some("x")), "whole number"),
        (insert(vec![field("id", None, Some("1"))]), "Duplicate"),
        (
            RowChange::Update {
                key: Vec::new(),
                fields: vec![field("name", None, Some("all"))],
            },
            "key of this table",
        ),
    ] {
        let saved = save(&mut database, "saved", vec![first(), second]).await;
        assert!(message(&saved).contains(expected), "{saved:?}");
        let changed = "SELECT COUNT(*) FROM edit.saved WHERE name = 'new'";
        assert_eq!(database.number(changed).await, 0, "{expected}");
    }

    let changes = vec![
        first(),
        update(2, "name", text("b"), None),
        // To what it was.
        update(2, "stock", Value::Int(7), Some("7")),
        insert(vec![
            field("id", None, Some("3")),
            field("name", None, Some("")),
        ]),
    ];
    let saved = save(&mut database, "saved", changes).await;
    assert_eq!((saved.count, saved.error), (4, None));
    let rows = read(&mut database, "saved", None).await.rows;
    let values = |id, name| [Value::Int(id), name, Value::Int(7)].map(Some).to_vec();
    assert_eq!(
        rows,
        [
            values(1, text("new")),
            values(2, Value::Null),
            values(3, text(""))
        ]
    );
    // Nothing is left behind for what runs next on this connection.
    let options = "SELECT @@SESSION.sql_mode, @@SESSION.innodb_lock_wait_timeout";
    let expected = [[text("ANSI_QUOTES"), Value::Int(50)]];
    assert_eq!(database.rows(options).await, expected);
}

/// MyISAM keeps every change at once.
#[tokio::test]
async fn without_transactions_it_says_how_many_were_saved() {
    let Some(server) = server().await else { return };
    let mut database = open(server).await;
    let create = "CREATE TABLE edit.simple (id int PRIMARY KEY, name varchar(5)) ENGINE = MyISAM; \
                  INSERT INTO edit.simple VALUES (1, 'a'), (2, 'b')";
    assert_eq!(database.run(create).await.result, Ok(Answer::QueryDone));
    let changes = vec![
        update(1, "name", text("a"), Some("new")),
        update(2, "name", text("old"), Some("new")),
        update(2, "name", text("b"), Some("new")),
    ];
    let saved = save(&mut database, "simple", changes).await;
    assert_eq!(saved.count, 1);
    assert!(saved.error.is_some());
    let changed = "SELECT COUNT(*) FROM edit.simple WHERE name = 'new'";
    assert_eq!(database.number(changed).await, 1);
}

#[tokio::test]
async fn rows_without_a_key_can_only_be_added() {
    let Some(server) = server().await else { return };
    let mut database = open(server).await;
    let create = "CREATE TABLE edit.keyless (id int NULL UNIQUE, name char(1)); \
                  CREATE TABLE edit.other_key (id int, code char(2) NOT NULL UNIQUE); \
                  INSERT INTO edit.other_key VALUES (1, 'aa')";
    assert_eq!(database.run(create).await.result, Ok(Answer::QueryDone));

    let rows = read(&mut database, "keyless", None).await;
    assert!(rows.read_only.is_some());
    let insert = RowChange::Insert { fields: Vec::new() };
    let saved = save(&mut database, "keyless", vec![insert]).await;
    assert_eq!((saved.count, saved.error), (1, None));

    let rows = read(&mut database, "other_key", None).await;
    assert_eq!(rows.read_only, None);
    let keys: Vec<_> = rows.columns.iter().map(|column| column.is_key).collect();
    assert_eq!(keys, [false, true]);
}

#[tokio::test]
async fn rows_are_deleted_together_or_not_at_all() {
    let Some(server) = server().await else { return };
    let mut database = open(server).await;
    let create = "CREATE TABLE edit.parent (id int PRIMARY KEY); \
                  CREATE TABLE edit.child (parent int, FOREIGN KEY (parent) REFERENCES edit.parent (id)); \
                  INSERT INTO edit.parent VALUES (1), (2), (3); INSERT INTO edit.child VALUES (2)";
    assert_eq!(database.run(create).await.result, Ok(Answer::QueryDone));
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
