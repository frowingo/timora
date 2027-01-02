//! Azure Cosmos DB with its own API, "for NoSQL", through the official library. It only
//! reads. See `docs/decisions/0023-cosmos-db.md`.

mod address;
mod connect;
mod highlight;
mod value;

use std::num::NonZeroU32;

use async_trait::async_trait;
use azure_data_cosmos::{
    CosmosClient, CosmosError, FeedScope,
    clients::ContainerClient,
    models::ContainerProperties,
    options::{MaxItemCountHint, QueryOptions},
};
use futures_util::{StreamExt as _, TryStreamExt as _};
use timora_core::{
    Capabilities, Column, Connection, ConnectionOptions, ConnectionString, DatabaseKind, DbObject,
    Document, Driver, DriverError, ErrorKind, Folder, FolderParent, Highlighter, QueryLanguage,
    QueryOutput, Table, TableDesign, Value,
};
use tokio_util::sync::CancellationToken;

use crate::sql;

use connect::error_for_user;
use value::Item;

const LIST: &str = "SELECT * FROM root";

/// How many items show which fields a container has.
const SAMPLE: &str = "SELECT TOP 100 * FROM c";

/// How many rows the library may hold in memory for `DISTINCT`, and groups for
/// `GROUP BY`. It returns an error for a query that needs more.
const HELD_ROWS: u64 = 100_000;

/// Azure charges for what is in a page, even if it is not shown.
const LARGEST_PAGE: usize = 1_001;

/// The most parts of a container that one query may read.
const MOST_PARTITIONS: u32 = 10_000;

/// The driver for Azure Cosmos DB for NoSQL.
pub struct CosmosDb;

#[async_trait]
impl Driver for CosmosDb {
    fn kind(&self) -> DatabaseKind {
        DatabaseKind::CosmosDb
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            default_schema: None,
            // The server knows them, but the library cannot ask for them.
            estimated_row_counts: false,
            query_language: QueryLanguage::Sql,
            queries_one_table: true,
            edits_rows: false,
            charges_for_queries: true,
        }
    }

    /// The language has no way to change anything.
    fn only_reads(&self, _query: &str) -> bool {
        true
    }

    fn format(&self, query: &str) -> Option<String> {
        let dialect = sql::Dialect::default();
        Some(sql::format::format(query, dialect, highlight::tokens))
    }

    fn highlighter(&self) -> Option<&'static dyn Highlighter> {
        Some(&highlight::CosmosSql)
    }

    fn server(&self, text: &str) -> Result<(String, Option<u16>), &'static str> {
        address::server(text)
    }

    fn connection_string(&self, text: &str) -> Option<Result<ConnectionString, String>> {
        address::connection_string(text)
    }

    fn browse(&self, _table: &Table) -> Option<String> {
        Some("SELECT TOP 100 * FROM c".into())
    }

    fn folders(&self, parent: FolderParent) -> &'static [Folder] {
        match parent {
            FolderParent::Database => &[Folder::Containers],
            FolderParent::ObjectIn(Folder::Containers) => &[Folder::Fields, Folder::Keys],
            _ => &[],
        }
    }

    async fn connect(
        &self,
        options: &ConnectionOptions,
    ) -> Result<Box<dyn Connection>, DriverError> {
        Ok(Box::new(CosmosDbConnection {
            client: connect::connect(options).await?,
            database: options.database.clone(),
            container: None,
        }))
    }
}

/// Every request stands alone, so there is no connection that could be lost: after a
/// problem with the network the next request simply works again.
struct CosmosDbConnection {
    client: CosmosClient,
    /// The place for queries. The server does not know about it.
    database: Option<String>,
    container: Option<String>,
}

#[async_trait]
impl Connection for CosmosDbConnection {
    fn is_open(&self) -> bool {
        true
    }

    fn current_database(&self) -> Option<&str> {
        self.database.as_deref()
    }

    async fn use_database(
        &mut self,
        name: &str,
        _cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        self.database = Some(name.to_owned());
        Ok(())
    }

    fn use_table(&mut self, name: Option<&str>) {
        self.container = name.map(str::to_owned);
    }

    async fn list_databases(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError> {
        let listing = async {
            let databases = self.client.query_databases(LIST, None).await?;
            databases.try_collect::<Vec<_>>().await
        };
        let found = request(listing, cancel).await?.into_iter();
        let mut names: Vec<_> = found.filter_map(|database| database.id).collect();
        names.sort_by_cached_key(|name| name.to_lowercase());
        Ok(names)
    }

    async fn list_tables(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Table>, DriverError> {
        let found = self.containers(database, cancel).await?.into_iter();
        let table = |container: ContainerProperties| Table {
            schema: None,
            name: container.id.into_owned(),
        };
        let mut tables: Vec<_> = found.map(table).collect();
        tables.sort_by_cached_key(|table| table.name.to_lowercase());
        Ok(tables)
    }

    async fn list_objects(
        &mut self,
        database: &str,
        owner: Option<&Table>,
        folder: Folder,
        cancel: &CancellationToken,
    ) -> Result<Vec<DbObject>, DriverError> {
        match (folder, owner) {
            (Folder::Fields, Some(owner)) => {
                let design = self.describe_table(database, owner, cancel).await?;
                let fields = design.columns.into_iter();
                Ok(fields
                    .map(|field| object(field.name, field.type_name))
                    .collect())
            }
            (Folder::Keys, Some(owner)) => {
                let containers = self.containers(database, cancel).await?;
                let mut containers = containers.iter();
                let container = containers.find(|container| container.id == owner.name);
                Ok(container.map(keys).unwrap_or_default())
            }
            _ => Err(DriverError::unsupported("listing these objects")),
        }
    }

    async fn describe_table(
        &mut self,
        database: &str,
        table: &Table,
        cancel: &CancellationToken,
    ) -> Result<TableDesign, DriverError> {
        let reading = async {
            let container = self.container(database, &table.name).await?;
            let everywhere = FeedScope::full_container();
            let items = container.query_items::<Item>(SAMPLE, everywhere, Some(options()));
            items.await?.try_collect::<Vec<_>>().await
        };
        Ok(value::design(&request(reading, cancel).await?))
    }

    async fn run_query(
        &mut self,
        text: &str,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let (Some(database), Some(container)) = (&self.database, &self.container) else {
            return Err(DriverError::new(
                ErrorKind::Server,
                "Choose a database and a container above the query first.",
            ));
        };
        // Other databases want it, and here it is an error.
        let text = text.trim_end().trim_end_matches(';');
        tokio::select! {
            biased;
            // The server only works while it answers a request for a page. Without the next
            // request the query is over, there and here.
            () = cancel.cancelled() => Err(DriverError::cancelled()),
            result = self.run(database, container, text, output) => result,
        }
    }
}

impl CosmosDbConnection {
    async fn container(
        &self,
        database: &str,
        container: &str,
    ) -> Result<ContainerClient, CosmosError> {
        let database = self.client.database_client(database);
        database.container_client(container, None).await
    }

    async fn containers(
        &self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<ContainerProperties>, DriverError> {
        let database = self.client.database_client(database);
        let listing = async {
            let containers = database.query_containers(LIST, None).await?;
            containers.try_collect().await
        };
        request(listing, cancel).await
    }

    async fn run(
        &self,
        database: &str,
        container: &str,
        text: &str,
        output: &mut QueryOutput,
    ) -> Result<(), DriverError> {
        let for_user = |error: &CosmosError| error_for_user(error, text);
        let container = self.container(database, container).await;
        let container = container.map_err(|error| for_user(&error))?;
        // One more than is shown, to know that there are more.
        let page = output.row_limit().saturating_add(1).min(LARGEST_PAGE);
        let page = u32::try_from(page).ok().and_then(NonZeroU32::new);
        let options = match page {
            Some(page) => options().with_max_item_count(MaxItemCountHint::Limit(page)),
            None => options(),
        };
        let everywhere = FeedScope::full_container();
        let items = container.query_items::<Item>(text, everywhere, Some(options));
        let mut pages = items.await.map_err(|error| for_user(&error))?.into_pages();

        let (mut charge, mut result) = (0.0, None);
        while !output.row_limit_reached() {
            let page = tokio::select! {
                biased;
                page = pages.next() => page,
                () = output.batch_due() => {
                    output.flush().await?;
                    continue;
                }
            };
            let page = match page {
                None => break,
                Some(Ok(page)) => page,
                Some(Err(error)) => {
                    if let Some(diagnostics) = error.diagnostics() {
                        charge += diagnostics.total_request_charge().value();
                        output.charged(charge).await?;
                    }
                    return Err(for_user(&error));
                }
            };
            charge += page.diagnostics().total_request_charge().value();
            output.charged(charge).await?;
            for Item(value) in page.into_items() {
                let kind = match result {
                    Some(kind) => kind,
                    None => *result.insert(Shape::start(&value, output).await?),
                };
                match (kind, value) {
                    (Shape::Documents, Value::Document(document)) => {
                        output.document(document).await?;
                    }
                    (Shape::Documents, value) => {
                        let fields = vec![(VALUE.to_owned(), value)];
                        output.document(Document { fields }).await?;
                    }
                    (Shape::Values, value) => output.row(vec![value]).await?,
                }
                if output.row_limit_reached() {
                    break;
                }
            }
        }
        if result.is_none() {
            output.start_documents().await?;
        }
        Ok(())
    }
}

/// The name for what has none, as in `SELECT VALUE COUNT(1) FROM c`.
const VALUE: &str = "value";

/// What a query returns. Its first item decides.
#[derive(Clone, Copy)]
enum Shape {
    Documents,
    Values,
}

impl Shape {
    async fn start(first: &Value, output: &mut QueryOutput) -> Result<Self, DriverError> {
        if matches!(first, Value::Document(_)) {
            output.start_documents().await?;
            return Ok(Self::Documents);
        }
        let column = Column {
            name: VALUE.into(),
            type_name: String::new(),
        };
        output.start_table(vec![column]).await?;
        Ok(Self::Values)
    }
}

fn options() -> QueryOptions {
    let options = QueryOptions::default().with_max_buffered_query_window(HELD_ROWS);
    let feed = options.feed.clone().with_max_fan_out(MOST_PARTITIONS);
    options.with_feed_options(feed)
}

/// Waits for a short request of our own.
async fn request<T>(
    request: impl Future<Output = Result<T, CosmosError>>,
    cancel: &CancellationToken,
) -> Result<T, DriverError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(DriverError::cancelled()),
        result = request => result.map_err(|error| error_for_user(&error, "")),
    }
}

fn object(name: String, detail: String) -> DbObject {
    DbObject {
        schema: None,
        name,
        detail,
    }
}

fn keys(container: &ContainerProperties) -> Vec<DbObject> {
    let partition = container.partition_key.paths().iter();
    let mut keys: Vec<_> = partition
        .map(|path| object(path.to_string(), "partition key".into()))
        .collect();
    if let Some(policy) = &container.unique_key_policy {
        keys.extend(
            policy
                .unique_keys
                .iter()
                .map(|key| object(key.paths.join(", "), "unique".into())),
        );
    }
    keys
}
