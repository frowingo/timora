//! What the explorer shows of a collection, and changing its documents.

use bson::{DateTime, Document as BsonDocument, doc, oid::ObjectId};
use mongodb::{IndexModel, options::IndexOptions};
use timora_core::{
    Answer, Comparison, EditableRows, FieldChange, Filter, Folder, RowChange, RowChanges,
    RowsRequest, Saved, Value,
};

use super::{Database, collection, container::server, observer};

async fn read(database: &mut Database, name: &str, filter: Option<Filter>) -> EditableRows {
    let request = database.session.read_rows(RowsRequest {
        database: "editing".into(),
        table: collection(name),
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
        database: "editing".into(),
        table: collection(name),
        changes,
    });
    match database.finish(&request).await.result {
        Ok(Answer::Saved(saved)) => saved,
        other => panic!("{other:?}"),
    }
}

async fn objects(database: &mut Database, name: &str, folder: Folder) -> Vec<(String, String)> {
    let session = &database.session;
    let request = session.list_objects("editing", Some(collection(name)), folder);
    match database.finish(&request).await.result {
        Ok(Answer::Objects(objects)) => objects
            .into_iter()
            .map(|object| (object.name, object.detail))
            .collect(),
        other => panic!("{other:?}"),
    }
}

fn field(column: &str, type_name: &str, before: Option<Value>, after: Option<&str>) -> FieldChange {
    FieldChange {
        column: column.into(),
        type_name: type_name.into(),
        before,
        after: after.map(str::to_owned),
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
async fn fields_and_indexes_are_listed() {
    let Some(server) = server().await else { return };
    let client = observer(server).await;
    let shapes = client.database("editing").collection("shapes");
    shapes
        .insert_many([
            doc! { "_id": 1, "name": "a", "size": 1 },
            doc! { "_id": 2, "name": "b", "size": 1.5 },
            doc! { "_id": 3, "name": null },
        ])
        .await
        .unwrap();
    let unique = IndexOptions::builder().unique(true).build();
    let index = IndexModel::builder().keys(doc! { "name": 1 });
    let index = index.options(unique).build();
    shapes.create_index(index).await.unwrap();

    let mut database = Database::open(server).await.unwrap();
    let indexes = objects(&mut database, "shapes", Folder::Indexes).await;
    let pair = |name: &str, detail: &str| (name.to_owned(), detail.to_owned());
    assert_eq!(
        indexes,
        [
            pair("_id_", "{ \"_id\": 1 }"),
            pair("name_1", "unique, { \"name\": 1 }")
        ]
    );
    let mut fields = objects(&mut database, "shapes", Folder::Fields).await;
    fields.sort();
    assert_eq!(fields[..2], [pair("_id", "int"), pair("name", "string")]);
    assert!(fields[2].1.contains("int") && fields[2].1.contains("double"));

    let request = database
        .session
        .describe_table("editing", collection("shapes"));
    let Ok(Answer::Design(design)) = database.finish(&request).await.result else {
        panic!("no design")
    };
    let size = design.columns.iter().find(|column| column.name == "size");
    let size = size.unwrap();
    assert!(size.nullable && !size.primary_key);
    assert_eq!(size.detail, "In 2 of 3 documents");
}

#[tokio::test]
async fn a_change_keeps_the_type_of_each_value() {
    let Some(server) = server().await else { return };
    let client = observer(server).await;
    let people = client
        .database("editing")
        .collection::<BsonDocument>("people");
    let id = ObjectId::parse_str("65f0c1a2b3c4d5e6f7a8b9c0").unwrap();
    let born = DateTime::parse_rfc3339_str("1990-05-01T00:00:00Z").unwrap();
    people
        .insert_one(doc! {
            "_id": id, "name": "Ada", "age": 5_i32, "visits": 6_i64, "score": 1.5,
            "active": true, "born": born, "tags": ["a"], "home": { "city": "İzmir" },
        })
        .await
        .unwrap();
    let mut database = Database::open(server).await.unwrap();
    let rows = read(&mut database, "people", None).await;
    let change = |edits: &[(&str, &str)]| {
        let index = |name: &str| rows.columns.iter().position(|column| column.name == name);
        let fields = edits.iter().map(|(name, after)| {
            let index = index(name).unwrap();
            let type_name = &rows.columns[index].type_name;
            field(name, type_name, rows.rows[0][index].clone(), Some(after))
        });
        RowChange::Update {
            key: vec![("_id".into(), rows.rows[0][0].clone().unwrap())],
            fields: fields.collect(),
        }
    };
    let new = RowChange::Update {
        key: vec![("_id".into(), rows.rows[0][0].clone().unwrap())],
        fields: vec![field("note", "string", None, Some("new"))],
    };
    let all = change(&[
        ("name", "5"),
        ("age", "7"),
        ("visits", "8"),
        ("score", "2"),
        ("active", "false"),
        ("born", "1991-05-01 10:00"),
        ("tags", "[\"b\", 1]"),
        ("home", "{ city: \"Muğla\" }"),
    ]);
    let saved = save(&mut database, "people", vec![all, new.clone()]).await;
    assert_eq!((saved.count, saved.error), (2, None));
    let born = DateTime::parse_rfc3339_str("1991-05-01T10:00:00Z").unwrap();
    let expected = doc! {
        "_id": id, "name": "5", "age": 7_i32, "visits": 8_i64, "score": 2.0,
        "active": false, "born": born, "tags": ["b", 1_i32], "home": { "city": "Muğla" },
        "note": "new",
    };
    let found = people.find_one(doc! {}).await.unwrap().unwrap();
    assert_eq!(found, expected);

    // What was read is no longer there, and `note` exists by now.
    for change in [change(&[("name", "x")]), new] {
        let saved = save(&mut database, "people", vec![change]).await;
        assert!(saved.error.unwrap().message.contains("Somebody else"));
    }
    let found = people.find_one(doc! {}).await.unwrap().unwrap();
    assert_eq!(found, expected);
}

#[tokio::test]
async fn documents_are_added_until_one_fails() {
    let Some(server) = server().await else { return };
    let client = observer(server).await;
    let items = client.database("editing").collection("items");
    items.insert_one(doc! { "_id": 1 }).await.unwrap();
    let mut database = Database::open(server).await.unwrap();
    let insert = |id: &str| RowChange::Insert {
        fields: vec![
            field("_id", "int", None, Some(id)),
            field("name", "string", None, None),
        ],
    };
    let changes = vec![insert("2"), insert("1"), insert("3")];
    let saved = save(&mut database, "items", changes).await;
    assert_eq!(saved.count, 1);
    let error = saved.error.unwrap();
    assert!(error.message.contains("duplicate key"), "{error}");
    let wrong = save(&mut database, "items", vec![insert("x")]).await;
    assert!(wrong.error.unwrap().message.contains("needs a number"));

    let rows = read(&mut database, "items", None).await.rows;
    // The first one does not have the field.
    assert_eq!(
        rows,
        [
            [Some(Value::Int(1)), None],
            [Some(Value::Int(2)), Some(Value::Null)]
        ]
    );
}

#[tokio::test]
async fn a_filter_finds_a_value_of_any_type() {
    let Some(server) = server().await else { return };
    let client = observer(server).await;
    let id = "65f0c1a2b3c4d5e6f7a8b9c1";
    let day = DateTime::parse_rfc3339_str("2024-03-01T00:00:00Z").unwrap();
    let object = ObjectId::parse_str(id).unwrap();
    client
        .database("editing")
        .collection("mixed")
        .insert_many([
            doc! { "_id": 1, "v": 5 },
            doc! { "_id": 2, "v": "5" },
            doc! { "_id": 3, "v": 10.5 },
            doc! { "_id": 4, "v": true },
            doc! { "_id": 5, "v": day },
            doc! { "_id": 6, "v": object },
            doc! { "_id": 7, "v": "A.b" },
            doc! { "_id": 8 },
        ])
        .await
        .unwrap();
    let mut database = Database::open(server).await.unwrap();
    use Comparison as C;
    for (comparison, value, expected) in [
        (C::Equal, "5", &[1, 2][..]),
        (C::Equal, "true", &[4]),
        (C::Equal, "2024-03-01", &[5]),
        (C::Equal, id, &[6]),
        (C::NotEqual, "5", &[3, 4, 5, 6, 7, 8]),
        (C::Greater, "2024-02-01", &[2, 5, 7]),
        (C::Less, "6", &[1, 2]),
        (C::GreaterOrEqual, "10.5", &[2, 3, 7]),
        (C::Contains, "a.", &[7]),
        (C::IsNull, "", &[8]),
        (C::IsNotNull, "", &[1, 2, 3, 4, 5, 6, 7]),
    ] {
        let filter = Filter {
            column: "v".into(),
            comparison,
            value: value.into(),
        };
        let rows = read(&mut database, "mixed", Some(filter)).await.rows;
        let mut ids: Vec<_> = rows
            .iter()
            .map(|row| match row[0] {
                Some(Value::Int(id)) => id,
                _ => 0,
            })
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, expected, "{comparison:?} {value}");
    }
}

#[tokio::test]
async fn documents_are_deleted_only_as_they_were_read() {
    let Some(server) = server().await else { return };
    let client = observer(server).await;
    let gone = client.database("editing").collection("gone");
    let id = ObjectId::parse_str("65f0c1a2b3c4d5e6f7a8b9c2").unwrap();
    gone.insert_many([
        doc! { "_id": id, "name": null, "tags": ["a", 1.5], "home": { "city": "İzmir" }, "a.b": 1 },
        doc! { "_id": 2 },
        doc! { "_id": 3, "name": "b" },
    ])
    .await
    .unwrap();
    let mut database = Database::open(server).await.unwrap();
    let rows = read(&mut database, "gone", None).await;
    let set = doc! { "$set": { "name": "c" } };
    gone.update_one(doc! { "_id": 3 }, set).await.unwrap();
    // Numbers come first. They are deleted one after another, until one fails.
    let all = (0..3).map(|row| delete(&rows, row)).collect();
    let saved = save(&mut database, "gone", all).await;
    assert_eq!(saved.count, 1);
    assert!(saved.error.unwrap().message.contains("Somebody else"));
    let rows = read(&mut database, "gone", None).await;
    assert_eq!(rows.rows.len(), 2);
    let all = (0..2).map(|row| delete(&rows, row)).collect();
    let saved = save(&mut database, "gone", all).await;
    assert_eq!((saved.count, saved.error), (2, None));
    assert_eq!(gone.count_documents(doc! {}).await.unwrap(), 0);
}
