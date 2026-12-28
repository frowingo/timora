//! Tests the driver for Azure Cosmos DB against the emulator, through the same bridge the
//! app uses. They need Docker and are skipped without it.

// Clippy only recognises test functions, not the helpers in this file.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod answers;
mod cancel;
mod container;

use std::{sync::Arc, time::Duration};

use azure_data_cosmos::{
    AccountReference, CosmosClient, RoutingStrategy,
    clients::ContainerClient,
    models::{ContainerProperties, PartitionKeyDefinition, UniqueKey, UniqueKeyPolicy},
    options::BinaryEncodingOptions,
};
use container::server;
use futures_util::{StreamExt as _, stream};
use secrecy::ExposeSecret as _;
use serde_json::{json, value::RawValue};
use timora_core::{
    Answer, ConnectionOptions, Document, DriverError, DriverRuntime, ErrorKind, EventKind, Events,
    Folder, QueryEvent, QueryRequest, RequestHandle, Row, Session, Table, Value,
};
use timora_drivers::CosmosDb;
use tokio::time::timeout;

/// A connection and everything needed to use it.
struct Database {
    session: Session,
    events: Events,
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
        let (session, connect, events) = runtime.open(Arc::new(CosmosDb), options.clone());
        let mut database = Self {
            session,
            events,
            _runtime: runtime,
        };
        database.finish(&connect).await.result?;
        Ok(database)
    }

    async fn on(server: &ConnectionOptions, name: &str) -> Self {
        let mut options = server.clone();
        options.database = Some(name.into());
        Self::open(&options).await.unwrap()
    }

    async fn next(&mut self) -> timora_core::Event {
        timeout(Duration::from_secs(60), self.events.recv())
            .await
            .expect("no event within 60 seconds")
            .expect("the session ended")
    }

    async fn finish(&mut self, request: &RequestHandle) -> Outcome {
        let mut output = Vec::new();
        loop {
            let event = self.next().await;
            assert_eq!(event.request, request.id());
            match event.kind {
                EventKind::Query(event) => output.push(event),
                EventKind::DatabaseChanged(_) => {}
                EventKind::Finished(result) => return Outcome { output, result },
            }
        }
    }

    async fn run(&mut self, query: &str) -> Outcome {
        let request = self.session.run_query(on_orders(QueryRequest::new(query)));
        self.finish(&request).await
    }

    /// Runs a query that must succeed, and returns its items as JSON.
    async fn json(&mut self, query: &str) -> Vec<String> {
        let outcome = self.run(query).await;
        assert_eq!(outcome.result, Ok(Answer::QueryDone), "{query}");
        let rows = outcome.rows().into_iter();
        let values = rows.map(|row| Value::Array(row).to_json());
        let documents = outcome.documents().into_iter();
        documents
            .map(|document| document.to_json())
            .chain(values)
            .collect()
    }
}

fn on_orders(query: QueryRequest) -> QueryRequest {
    QueryRequest {
        table: Some("orders".into()),
        ..query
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

    fn error(self) -> DriverError {
        self.result.unwrap_err()
    }

    /// The last charge that was reported.
    fn charge(&self) -> Option<f64> {
        let mut events = self.output.iter().rev();
        events.find_map(|event| match event {
            QueryEvent::Charged(units) => Some(*units),
            _ => None,
        })
    }
}

/// Creates a database with the container `orders`, partitioned by `customer`.
async fn create(server: &ConnectionOptions, name: &str) -> ContainerClient {
    let account = AccountReference::with_authentication_key(
        format!("{}:{}/", server.host, server.port).parse().unwrap(),
        server.password.expose_secret().to_owned(),
    );
    let client = CosmosClient::builder()
        .with_binary_encoding_options(BinaryEncodingOptions::new().with_enabled(false))
        .build(account, RoutingStrategy::PreferredRegions(Vec::new()))
        .await
        .unwrap();
    client.create_database(name, None).await.unwrap();
    let database = client.database_client(name);
    let key: UniqueKey = serde_json::from_value(json!({ "paths": ["/number"] })).unwrap();
    let orders = ContainerProperties::new("orders", PartitionKeyDefinition::from("/customer"))
        .with_unique_key_policy(UniqueKeyPolicy::default().with_unique_key(key));
    database.create_container(orders, None).await.unwrap();
    database.container_client("orders", None).await.unwrap()
}

/// Adds items `0`, `1` and so on, with this much text in each.
async fn insert(orders: &ContainerClient, count: usize, text: usize) {
    let text = "x".repeat(text);
    let inserts = stream::iter(0..count).map(|number| {
        let (id, customer) = (number.to_string(), format!("c{}", number % 7));
        // Written by hand, because `json!` sorts the fields in some builds.
        let item = format!(
            r#"{{"id": "{id}", "customer": "{customer}", "number": {number}, "text": "{text}"}}"#
        );
        let item: Box<RawValue> = serde_json::from_str(&item).unwrap();
        async move {
            let created = orders.create_item(customer, &id, item, None).await;
            created.unwrap();
        }
    });
    inserts.buffer_unordered(16).collect::<Vec<_>>().await;
}

#[tokio::test]
async fn lists_databases_containers_and_what_is_below_them() {
    let Some(server) = server().await else { return };
    insert(&create(server, "listed").await, 3, 1).await;
    let mut database = Database::open(server).await.unwrap();

    let request = database.session.list_databases();
    let Ok(Answer::Databases(names)) = database.finish(&request).await.result else {
        panic!("no databases");
    };
    assert!(names.contains(&"listed".to_owned()));

    let request = database.session.list_tables("listed");
    let table = Table {
        schema: None,
        name: "orders".into(),
    };
    let answer = database.finish(&request).await.result;
    assert_eq!(answer, Ok(Answer::Tables(vec![table.clone()])));

    for (folder, expected) in [
        (
            Folder::Keys,
            vec!["/customer partition key", "/number unique"],
        ),
        (
            Folder::Fields,
            vec![
                "id string",
                "customer string",
                "number number",
                "text string",
            ],
        ),
    ] {
        let list = &database.session;
        let request = list.list_objects("listed", Some(table.clone()), folder);
        let Ok(Answer::Objects(objects)) = database.finish(&request).await.result else {
            panic!("no {folder:?}");
        };
        let objects = objects.iter();
        let found: Vec<_> = objects
            .map(|object| format!("{} {}", object.name, object.detail))
            .collect();
        assert_eq!(found[..expected.len()], expected);
    }

    let request = database.session.list_tables("missing");
    let error = database.finish(&request).await.error();
    assert_eq!(error.kind, ErrorKind::Server, "{error:?}");
}

#[tokio::test]
async fn shows_items_as_they_are_and_what_they_cost() {
    let Some(server) = server().await else { return };
    let orders = create(server, "shown").await;
    // The order of the fields, and a number that is too large for JavaScript.
    let json = r#"{"z": 9007199254740993, "id": "1", "customer": "ö", "a": {"y": [1.5, null], "b": true}}"#;
    let item: Box<RawValue> = serde_json::from_str(json).unwrap();
    orders.create_item("ö", "1", &item, None).await.unwrap();
    let mut database = Database::on(server, "shown").await;

    let outcome = database.run("SELECT * FROM c;").await;
    let documents = outcome.documents();
    let shown = documents[0].to_json();
    assert!(shown.starts_with(json.trim_end_matches('}')), "{shown}");
    assert!(outcome.charge().unwrap() > 0.0);

    assert_eq!(
        database.json("SELECT c.a.y, c.a.missing FROM c").await,
        [r#"{"y": [1.5, null]}"#]
    );
    assert_eq!(
        database.json("SELECT VALUE c.a.y FROM c").await,
        ["[[1.5, null]]"]
    );
    assert_eq!(database.json("SELECT * FROM c WHERE false").await.len(), 0);
}

/// What the server does not do itself for a container with several parts.
#[tokio::test]
async fn sorts_groups_and_counts_over_all_partition_keys() {
    let Some(server) = server().await else { return };
    insert(&create(server, "grouped").await, 30, 1).await;
    let mut database = Database::on(server, "grouped").await;

    assert_eq!(
        database
            .json("SELECT TOP 3 VALUE c.number FROM c ORDER BY c.number DESC")
            .await,
        ["[29]", "[28]", "[27]"]
    );
    assert_eq!(
        database.json("SELECT VALUE COUNT(1) FROM c").await,
        ["[30]"]
    );
    let groups = "SELECT c.customer, COUNT(1) AS orders FROM c GROUP BY c.customer";
    let mut groups = database.json(groups).await;
    groups.sort();
    assert_eq!(groups.len(), 7);
    assert_eq!(groups[0], r#"{"customer": "c0", "orders": 5}"#);

    let distinct = "SELECT DISTINCT VALUE c.customer FROM c";
    let error = database.run(distinct).await.error();
    assert!(error.message.contains("TOP"), "{error:?}");
    let distinct = "SELECT DISTINCT TOP 100000 VALUE c.customer FROM c";
    assert_eq!(database.json(distinct).await.len(), 7);
    let sorted = "SELECT DISTINCT VALUE c.customer FROM c ORDER BY c.customer";
    assert_eq!(database.json(sorted).await.len(), 7);
}

#[tokio::test]
async fn stops_at_the_limit_without_reading_everything() {
    let Some(server) = server().await else { return };
    insert(&create(server, "limited").await, 50, 1).await;
    let mut database = Database::on(server, "limited").await;

    for (limit, reached) in [(10, true), (50, false)] {
        let mut query = on_orders(QueryRequest::new("SELECT * FROM c"));
        query.row_limit = limit;
        let request = database.session.run_query(query);
        let outcome = database.finish(&request).await;
        assert_eq!(outcome.result, Ok(Answer::QueryDone));
        assert_eq!(outcome.documents().len(), limit);
        let event = QueryEvent::RowLimitReached(limit);
        assert_eq!(outcome.output.contains(&event), reached);
    }

    let request = on_orders(QueryRequest::complete("SELECT * FROM c", 0, None));
    let request = database.session.run_query(request);
    assert_eq!(database.finish(&request).await.documents().len(), 50);
}

#[tokio::test]
async fn says_what_is_wrong_and_where() {
    let Some(server) = server().await else { return };
    create(server, "wrong").await;
    let mut database = Database::on(server, "wrong").await;

    let error = database.run("SELECT *\nFORM c").await.error();
    assert_eq!(error.kind, ErrorKind::Server);
    assert_eq!((error.code, error.line), (Some(400), Some(2)), "{error:?}");
    assert!(error.message.starts_with("Syntax error"), "{error:?}");
    assert!(!error.message.contains('{'), "{error:?}");

    let mut query = QueryRequest::new("SELECT * FROM c");
    let request = database.session.run_query(query.clone());
    let error = database.finish(&request).await.error();
    assert!(error.message.contains("Choose a database"), "{error:?}");

    query.table = Some("missing".into());
    let request = database.session.run_query(query);
    let error = database.finish(&request).await.error();
    assert_eq!(error.code, Some(404), "{error:?}");

    // The session goes on.
    assert_eq!(database.json("SELECT VALUE 1").await, ["[1]"]);
}

/// So that a page size of the library cannot become 0.
#[tokio::test]
async fn a_limit_of_nothing_is_no_problem() {
    let Some(server) = server().await else { return };
    insert(&create(server, "nothing").await, 2, 1).await;
    let mut database = Database::on(server, "nothing").await;
    let mut query = on_orders(QueryRequest::new("SELECT * FROM c"));
    query.row_limit = 0;
    let request = database.session.run_query(query);
    let outcome = database.finish(&request).await;
    assert!(outcome.output.contains(&QueryEvent::RowLimitReached(0)));
}

/// As in the app, where a connection is tested before it is used.
#[tokio::test]
async fn one_runtime_opens_an_account_again_and_again() {
    let Some(server) = server().await else { return };
    let runtime = DriverRuntime::new().unwrap();
    for _ in 0..4 {
        let (_session, _connect, mut events) = runtime.open(Arc::new(CosmosDb), server.clone());
        let since = std::time::Instant::now();
        let event = timeout(Duration::from_secs(20), events.recv()).await;
        let event = event.expect("it hangs").unwrap();
        eprintln!("{:?} {:?}", since.elapsed(), event.kind);
        assert!(
            matches!(event.kind, EventKind::Finished(Ok(_))),
            "{event:?}"
        );
    }
}
