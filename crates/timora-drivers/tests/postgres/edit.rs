//! Reading rows to edit them, and writing the changes.

use timora_core::{
    Answer, Comparison, EditableRows, ErrorKind, FieldChange, Filter, RowChange, RowChanges,
    RowsRequest, Saved, Value,
};

use super::{Database, container::server, table};

async fn read(database: &mut Database, name: &str, filter: Option<Filter>) -> EditableRows {
    let request = database.session.read_rows(RowsRequest {
        database: "postgres".into(),
        table: table("public", name),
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
        database: "postgres".into(),
        table: table("public", name),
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
    let mut database = Database::open(server).await.unwrap();
    database
        .run(
            "CREATE EXTENSION hstore; CREATE TYPE mood AS ENUM ('sad', 'ok');
             CREATE DOMAIN small AS int CHECK (value < 10)",
        )
        .await;
    let types = [
        ("boolean", "true", "false"),
        ("smallint", "1", "255"),
        ("bigint", "1", "-9007199254740993"),
        ("double precision", "1e20", "1.5e10"),
        ("real", "0.1", "2.5"),
        ("money", "1.5", "$2.25"),
        ("numeric(10, 3)", "1.5", "22.125"),
        ("date", "'2024-03-01'", "2024-12-05"),
        ("time(3)", "'10:00'", "11:12:13.123"),
        ("timestamp", "'2024-03-01'", "2024-12-05 10:11:12.123456"),
        (
            "timestamptz",
            "'2024-03-01 10:00+03'",
            "2024-12-05 10:11:12+00",
        ),
        ("interval", "'1 day'", "2 days 03:00:00"),
        (
            "uuid",
            "'0e984725-c51c-4bf4-9960-e1c80e27aba0'",
            "6f9619ff-8b86-d011-b42d-00c04fc964ff",
        ),
        ("bytea", "'\\x01'", "0x00FF"),
        ("char(3)", "'ab'", "xyz"),
        ("varchar(20)", "'O''Neil'", "x' OR 1=1 --"),
        ("text", "'a\\'", "Çiğdem\\\nve \\'son'"),
        ("xml", "'<a/>'", "<b> x </b>"),
        ("json", "'{\"a\":  1}'", "{\"b\":  2}"),
        ("jsonb", "'[1]'", "{\"b\": 2}"),
        ("int[]", "'{1,2}'", "{3,NULL}"),
        ("json[]", "'{1}'", "{2}"),
        ("inet", "'10.0.0.1'", "10.0.0.2"),
        ("point", "'(1,2)'", "(3,4)"),
        ("mood", "'sad'", "ok"),
        ("small", "1", "9"),
        ("hstore", "'a=>1'", "\"b\"=>\"2\""),
    ];
    let columns = types.iter().enumerate();
    let columns: Vec<_> = columns
        .map(|(index, (name, value, _))| format!("c{index} {name} DEFAULT {value}"))
        .collect();
    let create = format!(
        "CREATE TABLE every_type (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, {}); \
         INSERT INTO every_type DEFAULT VALUES",
        columns.join(", ")
    );
    assert_eq!(database.run(&create).await.result, Ok(Answer::QueryDone));

    let rows = read(&mut database, "every_type", None).await;
    assert_eq!(rows.read_only, None);
    assert!(rows.columns[0].is_key && !rows.columns[0].can_update);
    // A row is found again by each of its old values, and by all together.
    let fields = types.iter().enumerate().map(|(index, (_, _, after))| {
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
    for (value, (name, _, after)) in rows.rows[0][1..].iter().zip(types) {
        let expected = match name {
            "boolean" => Value::Bool(false),
            "smallint" => Value::Int(255),
            "small" => Value::Int(9),
            "bigint" => Value::Int(-9_007_199_254_740_993),
            "double precision" => Value::Float(1.5e10),
            "real" => Value::Float(2.5),
            "numeric(10, 3)" => Value::Decimal(after.into()),
            "uuid" => Value::Id(after.into()),
            "bytea" => Value::Bytes(vec![0, 255]),
            "date" | "time(3)" | "timestamp" | "timestamptz" => Value::DateTime(after.into()),
            _ => Value::Text(after.into()),
        };
        assert_eq!(value.as_ref(), Some(&expected), "{name}");
    }

    // And each can be a filter.
    for (index, (name, _, after)) in types.iter().enumerate() {
        // The server cannot compare these.
        if *name == "json[]" {
            continue;
        }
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
    database.run("UPDATE every_type SET c0 = true").await;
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
    let mut database = Database::open(server).await.unwrap();
    let create = "CREATE TABLE filtered (id int PRIMARY KEY, name varchar(20)); \
                  INSERT INTO filtered VALUES (3, 'c 50%'), (1, 'a'), (2, NULL)";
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
        ("name", C::Equal, "a", &[1]),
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
        database: "postgres".into(),
        table: table("public", "filtered"),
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
    let mut database = Database::open(server).await.unwrap();
    let create = "CREATE TABLE saved (id int PRIMARY KEY, name varchar(5), \
                  stock int NOT NULL DEFAULT 7); \
                  INSERT INTO saved (id, name) VALUES (1, 'a'), (2, 'b')";
    assert_eq!(database.run(create).await.result, Ok(Answer::QueryDone));
    let text = |text: &str| Value::Text(text.into());

    let first = || update(1, "name", text("a"), Some("new"));
    let insert = |fields| RowChange::Insert { fields };
    for (second, expected) in [
        (update(2, "name", text("old"), Some("x")), "Somebody else"),
        (update(9, "name", text("b"), Some("x")), "Somebody else"),
        (update(2, "name", text("b"), Some("too long")), "too long"),
        (update(2, "stock", Value::Int(7), None), "not-null"),
        (
            update(2, "stock", Value::Int(7), Some(" ")),
            "needs a value",
        ),
        (
            update(2, "stock", Value::Int(7), Some("x")),
            "invalid input",
        ),
        (insert(vec![field("id", None, Some("1"))]), "duplicate key"),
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
        let changed = "SELECT count(*) FROM saved WHERE name = 'new'";
        assert_eq!(database.number(changed).await, 0, "{expected}");
    }

    let changes = vec![
        first(),
        update(2, "name", text("b"), None),
        insert(vec![
            field("id", None, Some("3")),
            field("name", None, Some("")),
        ]),
    ];
    let saved = save(&mut database, "saved", changes).await;
    assert_eq!((saved.count, saved.error), (3, None));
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
    let state = "SELECT count(*) FROM pg_stat_activity WHERE pid = pg_backend_pid() \
                 AND xact_start < query_start";
    assert_eq!(database.number(state).await, 0);
    let timeout = database.rows("SHOW lock_timeout").await;
    assert_eq!(timeout, [[text("0")]]);
}

#[tokio::test]
async fn rows_without_a_key_can_only_be_added() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let create = "CREATE TABLE keyless (id int NULL UNIQUE, name char(1)); \
                  CREATE TABLE other_key (id int, code char(2) NOT NULL); \
                  CREATE UNIQUE INDEX ON other_key (code) INCLUDE (id); \
                  INSERT INTO other_key VALUES (1, 'aa')";
    assert_eq!(database.run(create).await.result, Ok(Answer::QueryDone));

    let rows = read(&mut database, "keyless", None).await;
    assert!(rows.read_only.is_some());
    let insert = RowChange::Insert { fields: Vec::new() };
    let saved = save(&mut database, "keyless", vec![insert]).await;
    assert_eq!(saved.count, 1);

    let rows = read(&mut database, "other_key", None).await;
    assert_eq!(rows.read_only, None);
    let keys: Vec<_> = rows.columns.iter().map(|column| column.is_key).collect();
    assert_eq!(keys, [false, true]);
}

#[tokio::test]
async fn rows_are_deleted_together_or_not_at_all() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let create = "CREATE TABLE parent (id int PRIMARY KEY); \
                  CREATE TABLE child (parent int REFERENCES parent (id)); \
                  INSERT INTO parent VALUES (1), (2), (3); INSERT INTO child VALUES (2)";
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
