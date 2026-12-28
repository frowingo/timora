//! Tests the MongoDB driver against a real server, through the same bridge the
//! app uses. They need Docker and are skipped without it.

// Clippy only recognises test functions, not the helpers in this file.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod cancel;
mod connect;
mod container;
mod dropped;
mod edit;
mod large;
#[path = "../shared/proxy.rs"]
mod proxy;

use std::{sync::Arc, time::Duration};

use bson::{Bson, Document as BsonDocument, doc, oid::ObjectId};
use container::server;
use mongodb::{Client, options::ClientOptions};
use secrecy::ExposeSecret as _;
use timora_core::{
    Answer, ConnectionOptions, Document, DriverError, DriverRuntime, ErrorKind, EventKind, Events,
    QueryEvent, QueryRequest, RequestHandle, Row, RowCount, Session, Table, Value,
};
use timora_drivers::MongoDb;
use tokio::time::timeout;

/// A connection and everything needed to use it.
struct Database {
    session: Session,
    events: Events,
    /// The database reported last.
    current: Option<String>,
    _runtime: DriverRuntime,
}

#[derive(Debug)]
struct Outcome {
    output: Vec<QueryEvent>,
    result: Result<Answer, DriverError>,
}

impl Database {
    async fn open(options: &ConnectionOptions) -> Result<Self, DriverError> {
        let runtime = DriverRuntime::new().unwrap();
        let (session, connect, events) = runtime.open(Arc::new(MongoDb), options.clone());
        let mut database = Self {
            session,
            events,
            current: None,
            _runtime: runtime,
        };
        database.finish(&connect).await.result?;
        Ok(database)
    }

    /// Opens a connection whose queries run on this database.
    async fn on(server: &ConnectionOptions, name: &str) -> Self {
        let mut options = server.clone();
        options.database = Some(name.into());
        Self::open(&options).await.unwrap()
    }

    async fn next(&mut self) -> Option<timora_core::Event> {
        timeout(Duration::from_secs(60), self.events.recv())
            .await
            .expect("no event within 60 seconds")
    }

    async fn finish(&mut self, request: &RequestHandle) -> Outcome {
        let mut output = Vec::new();
        loop {
            let event = self.next().await.expect("the session ended");
            assert_eq!(event.request, request.id());
            match event.kind {
                EventKind::Query(event) => output.push(event),
                EventKind::DatabaseChanged(name) => self.current = Some(name),
                EventKind::Finished(result) => return Outcome { output, result },
            }
        }
    }

    async fn run(&mut self, query: &str) -> Outcome {
        let request = self.session.run_query(QueryRequest::new(query));
        self.finish(&request).await
    }

    /// Runs a query that must succeed, and returns its documents as JSON.
    async fn json(&mut self, query: &str) -> Vec<String> {
        let outcome = self.run(query).await;
        assert_eq!(outcome.result, Ok(Answer::QueryDone), "{query}");
        outcome.documents().iter().map(Document::to_json).collect()
    }

    async fn databases(&mut self) -> Vec<String> {
        let request = self.session.list_databases();
        match self.finish(&request).await.result {
            Ok(Answer::Databases(databases)) => databases,
            other => panic!("{other:?}"),
        }
    }
}

impl Outcome {
    fn documents(&self) -> Vec<Document> {
        let batches = self.output.iter().filter_map(|event| match event {
            QueryEvent::Documents(documents) => Some(documents.clone()),
            _ => None,
        });
        batches.flatten().collect()
    }

    fn rows(&self) -> Vec<Row> {
        let batches = self.output.iter().filter_map(|event| match event {
            QueryEvent::Rows(rows) => Some(rows.clone()),
            _ => None,
        });
        batches.flatten().collect()
    }

    fn error(&self) -> &DriverError {
        self.result.as_ref().expect_err("the request succeeded")
    }
}

/// A client that has nothing to do with Timora, to prepare data and to look at
/// what the server does.
async fn observer(server: &ConnectionOptions) -> Client {
    let address = format!("mongodb://{}:{}/", server.host, server.port);
    let mut options = ClientOptions::parse(address).await.unwrap();
    let mut credential = mongodb::options::Credential::default();
    credential.username = Some(server.user.clone());
    credential.password = Some(server.password.expose_secret().into());
    options.credential = Some(credential);
    Client::with_options(options).unwrap()
}

/// Well past the usual limit and the queue.
const MANY: i32 = 50_000;

async fn insert_many(client: &Client, database: &str) {
    let numbers = client.database(database).collection("numbers");
    let documents = (0..MANY).map(|id| doc! { "_id": id, "odd": id % 2 == 1 });
    numbers.insert_many(documents).await.unwrap();
}

fn collection(name: &str) -> Table {
    Table {
        schema: None,
        name: name.into(),
    }
}

#[tokio::test]
async fn lists_databases_collections_and_counts() {
    let Some(server) = server().await else { return };
    let observed = observer(server).await;
    let shop = observed.database("catalog");
    for (name, count) in [("orders", 1234), ("a.b", 1), ("Notes", 0)] {
        shop.create_collection(name).await.unwrap();
        if count > 0 {
            let documents = (0..count).map(|id| doc! { "_id": id });
            shop.collection(name).insert_many(documents).await.unwrap();
        }
    }
    shop.create_collection("view")
        .view_on("orders")
        .await
        .unwrap();

    let mut database = Database::open(server).await.unwrap();
    assert_eq!(database.current, None);
    let databases = database.databases().await;
    assert!(databases.contains(&"catalog".into()));
    // The ones of the server come last.
    let last = databases.iter().position(|name| name == "admin").unwrap();
    assert!(databases[last..].iter().all(|name| name != "catalog"));

    let request = database.session.list_tables("catalog");
    let names = ["a.b", "Notes", "orders"].map(collection);
    assert_eq!(
        database.finish(&request).await.result,
        Ok(Answer::Tables(names.to_vec()))
    );
    let request = database.session.estimate_row_counts("catalog");
    let Ok(Answer::RowCounts(counts)) = database.finish(&request).await.result else {
        panic!("no counts")
    };
    let counts: Vec<_> = counts
        .into_iter()
        .map(|count| (count.table.name, count.rows))
        .collect();
    let expected = [("a.b", 1), ("Notes", 0), ("orders", 1234)];
    let expected = expected.map(|(name, count)| (name.to_owned(), RowCount::Estimated(count)));
    assert_eq!(counts, expected);
}

#[tokio::test]
async fn a_user_without_the_right_to_list_sees_their_own() {
    let Some(server) = server().await else { return };
    let observed = observer(server).await;
    let own = observed.database("own");
    own.collection("things")
        .insert_one(doc! { "_id": 1 })
        .await
        .unwrap();
    observed
        .database("hidden")
        .collection("secrets")
        .insert_one(doc! { "_id": 1 })
        .await
        .unwrap();
    let password = server.password.expose_secret();
    own.run_command(doc! { "createUser": "clerk", "pwd": password, "roles": ["read"] })
        .await
        .unwrap();

    let mut options = server.clone();
    options.user = "clerk".into();
    let error = Database::open(&options).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Authentication);
    assert!(error.message.contains("authSource"));

    options.mongodb.options = "authSource=own".into();
    options.database = Some("own".into());
    let mut database = Database::open(&options).await.unwrap();
    assert_eq!(database.databases().await, ["own"]);
    assert_eq!(database.json("db.things.find()").await, ["{\"_id\": 1}"]);

    let outcome = database
        .run("\ndb.getSiblingDB('hidden').secrets.find()")
        .await;
    assert_eq!(outcome.error().kind, ErrorKind::Server);
    assert_eq!(outcome.error().code, Some(13));
    assert_eq!(outcome.error().line, Some(2));

    // One that does not exist can still be named.
    options.database = Some("new".into());
    let mut database = Database::open(&options).await.unwrap();
    assert_eq!(database.databases().await, ["new", "own"]);
}

#[tokio::test]
async fn runs_every_kind_of_query() {
    let Some(server) = server().await else { return };
    let people = observer(server).await.database("people");
    let id = ObjectId::new();
    people
        .collection("users")
        .insert_many([
            doc! { "_id": id, "name": "Ada", "age": 36, "tags": ["a", "b"] },
            doc! { "_id": 2, "name": "bob", "age": 5_000_000_000_i64, "tags": ["b"] },
            doc! { "_id": 3, "name": "Cem", "address": { "city": "Izmir" }, "age": null },
        ])
        .await
        .unwrap();
    let mut database = Database::on(server, "people").await;
    assert_eq!(database.current.as_deref(), Some("people"));

    let query = "db.users.find({ name: /^[ab]/i }, { _id: 0, tags: 0 }).sort({ name: -1 })";
    assert_eq!(
        database.json(query).await,
        [
            r#"{"name": "bob", "age": 5000000000}"#,
            r#"{"name": "Ada", "age": 36}"#
        ]
    );
    let query = format!("db.users.find({{ _id: ObjectId('{id}') }}, {{ name: 1, _id: 0 }})");
    assert_eq!(database.json(&query).await, [r#"{"name": "Ada"}"#]);
    let query = "db.users.find({}, { name: 1, _id: 0 }).sort({ name: 1 }).skip(1).limit(1)";
    assert_eq!(database.json(query).await, [r#"{"name": "Cem"}"#]);
    // Capitals do not matter with this collation.
    let query =
        "db.users.find({ name: 'BOB' }, { _id: 1 }).collation({ locale: 'en', strength: 2 })";
    assert_eq!(database.json(query).await, [r#"{"_id": 2}"#]);
    let query = "db.users.findOne({ 'address.city': 'Izmir' }, { address: 1 })";
    assert_eq!(
        database.json(query).await,
        [r#"{"_id": 3, "address": {"city": "Izmir"}}"#]
    );
    let query = "db.users.aggregate([
        { $unwind: '$tags' },
        { $group: { _id: '$tags', count: { $sum: 1 } } },
        { $sort: { _id: 1 } },
    ], { allowDiskUse: true })";
    assert_eq!(
        database.json(query).await,
        [r#"{"_id": "a", "count": 1}"#, r#"{"_id": "b", "count": 2}"#]
    );

    for (query, name, rows) in [
        (
            "countDocuments({ age: null })",
            "count",
            vec![Value::Int(1)],
        ),
        ("find({ _id: 2 }).count()", "count", vec![Value::Int(1)]),
        ("estimatedDocumentCount()", "count", vec![Value::Int(3)]),
        (
            "distinct('tags', { _id: { $ne: 3 } })",
            "tags",
            vec![Value::Text("a".into()), Value::Text("b".into())],
        ),
    ] {
        let outcome = database.run(&format!("db.users.{query}")).await;
        assert_eq!(outcome.result, Ok(Answer::QueryDone), "{query}");
        let Some(QueryEvent::TableStarted(columns)) = outcome.output.first() else {
            panic!("{outcome:?}")
        };
        assert_eq!(columns[0].name, name);
        let found: Vec<_> = outcome.rows().into_iter().flatten().collect();
        assert_eq!(found, rows, "{query}");
    }

    // Nothing found is still a list.
    let outcome = database.run("db.users.find({ _id: 9 })").await;
    assert_eq!(outcome.output, [QueryEvent::DocumentsStarted]);
}

#[tokio::test]
async fn an_error_names_the_line_and_leaves_the_connection() {
    let Some(server) = server().await else { return };
    let mut database = Database::on(server, "errors").await;

    let query = "db.a.findOne()\ndb.a.find({ b: { $nope: 1 } })\ndb.a.findOne()";
    let outcome = database.run(query).await;
    let error = outcome.error();
    assert_eq!((error.kind, error.line), (ErrorKind::Server, Some(2)));
    assert!(error.message.contains("$nope"), "{error}");

    let outcome = database.run("db.a.insertOne({ b: 1 })").await;
    assert!(outcome.error().message.contains("only reads"));
    assert_eq!(database.json("db.a.find()").await, [""; 0]);

    // Nothing was chosen.
    let mut database = Database::open(server).await.unwrap();
    let outcome = database.run("db.a.find()").await;
    assert!(outcome.error().message.contains("Choose a database"));
    let request = database.session.use_database("errors");
    let result = database.finish(&request).await.result;
    assert_eq!(result, Ok(Answer::DatabaseUsed));
    assert_eq!(database.current.as_deref(), Some("errors"));
    assert_eq!(database.json("db.a.find()").await, [""; 0]);
}

#[tokio::test]
async fn a_large_collection_is_limited_or_read_completely() {
    let Some(server) = server().await else { return };
    let observed = observer(server).await;
    insert_many(&observed, "large").await;
    let mut database = Database::open(server).await.unwrap();

    let mut request = QueryRequest::new("db.numbers.find().sort({ _id: 1 })");
    request.database = Some("large".into());
    let request = database.session.run_query(request);
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.documents().len(), 1000);
    assert_eq!(
        outcome.output.last(),
        Some(&QueryEvent::RowLimitReached(1000))
    );
    // The server does not keep the rest ready.
    let open = async || {
        let admin = observed.database("admin");
        let status = admin.run_command(doc! { "serverStatus": 1 }).await.unwrap();
        let cursors = status
            .get_document("metrics")
            .unwrap()
            .get_document("cursor");
        let open = cursors.unwrap().get_document("open").unwrap();
        open.get("total").and_then(Bson::as_i64).unwrap()
    };
    let mut left = open().await;
    for _ in 0..50 {
        if left == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        left = open().await;
    }
    // Another test can have one at any time, but not for as long as this.
    assert_eq!(left, 0);

    let query = "db.numbers.findOne(); db.numbers.find({ odd: true }).sort({ _id: 1 })";
    let request = QueryRequest::complete(query, 1, Some("large".into()));
    let request = database.session.run_query(request);
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.result, Ok(Answer::QueryDone));
    let ids = outcome.documents().into_iter().map(|document| {
        let (_, id) = document.fields.into_iter().next().unwrap();
        id
    });
    let expected = (0..i64::from(MANY))
        .filter(|id| id % 2 == 1)
        .map(Value::Int);
    assert!(ids.eq(expected));
}

/// The conversion of each type is tested without a server. This checks that the
/// server returns what was stored, in the same order.
#[tokio::test]
async fn every_type_arrives_as_it_was_stored() {
    let Some(server) = server().await else { return };
    let stored: BsonDocument = {
        let json = r#"{"_id": 1, "z": null, "bool": true, "long": {"$numberLong": "9223372036854775807"}, "double": 5.0, "nan": {"$numberDouble": "NaN"}, "text": "ç", "list": [1, {"a": []}], "id": {"$oid": "65f0c1a2b3c4d5e6f7a8b9c0"}, "date": {"$date": "2024-03-01T10:00:00.123Z"}, "early": {"$date": "0001-01-01T00:00:00Z"}, "decimal": {"$numberDecimal": "12345678901234567890.1234567890"}, "bytes": {"$binary": {"base64": "AP8=", "subType": "00"}}, "uuid": {"$uuid": "00112233-4455-6677-8899-aabbccddeeff"}, "regex": {"$regularExpression": {"pattern": "a", "options": "im"}}, "code": {"$code": "f()"}, "time": {"$timestamp": {"t": 7, "i": 9}}, "min": {"$minKey": 1}, "max": {"$maxKey": 1}}"#;
        // The map in between would sort the fields.
        let mut parser = Database::on(server, "types").await;
        let outcome = parser
            .run(&format!("db.aggregate([{{ $documents: [{json}] }}])"))
            .await;
        assert_eq!(outcome.result, Ok(Answer::QueryDone));
        let echoed: Vec<_> = outcome.documents().iter().map(Document::to_json).collect();
        // What was copied from a result works in a query, and comes back.
        assert_eq!(echoed, [json]);
        let json: serde_json::Value = serde_json::from_str(json).unwrap();
        let Bson::Document(document) = Bson::try_from(json).unwrap() else {
            panic!("not a document")
        };
        document
    };
    let types = observer(server).await.database("types");
    let values = types.collection::<BsonDocument>("values");
    values.insert_one(&stored).await.unwrap();

    let mut database = Database::on(server, "types").await;
    let found = database.json("db.values.find()").await;
    let found: serde_json::Value = serde_json::from_str(&found[0]).unwrap();
    let found = Bson::try_from(found).unwrap();
    // `NaN` does not equal itself.
    assert_eq!(
        format!("{:?}", sorted(&found)),
        format!("{:?}", sorted(&Bson::Document(stored)))
    );
}

fn sorted(value: &Bson) -> Vec<(String, Bson)> {
    let Bson::Document(document) = value else {
        return Vec::new();
    };
    let mut fields: Vec<_> = document.clone().into_iter().collect();
    fields.sort_by(|(a, _), (b, _)| a.cmp(b));
    fields
}
