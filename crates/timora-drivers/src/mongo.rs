//! MongoDB, through its official driver. It only reads. See
//! `docs/decisions/0013-mongodb.md`.

mod address;
mod connect;
mod highlight;
mod scanner;
mod shell;
mod value;

use std::{pin::pin, time::Duration};

use async_trait::async_trait;
use bson::{Bson, Document as BsonDocument, RawBson, RawDocumentBuf, doc};
use futures_util::{StreamExt as _, TryStreamExt as _, stream};
use mongodb::{
    Client, ClientSession, Collection, SessionCursor,
    action::Action as _,
    error::{Error, ErrorKind as Reason},
    options::{Collation, CollationStrength, Hint},
};
use timora_core::{
    Capabilities, Column, Connection, ConnectionOptions, ConnectionString, DatabaseKind, Driver,
    DriverError, ErrorKind, Highlighter, MongoDbSettings, QueryLanguage, QueryOutput, RowCount,
    Table, TableRowCount, Value,
};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use shell::{Action, Options, Statement};

/// How long the server may take to confirm that it stopped a query. After that
/// the connection of the query is closed, which also stops it.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

/// How many documents to fetch at a time. The server's own choice can be 16 MB,
/// which is much more than most queries show.
const BATCH_SIZE: u32 = 500;

/// How many collections are counted at the same time.
const COUNTS_AT_ONCE: usize = 4;

/// Every server has these. They come after the user's own.
const SYSTEM_DATABASES: &[&str] = &["admin", "config", "local"];

/// The driver for MongoDB.
pub struct MongoDb;

#[async_trait]
impl Driver for MongoDb {
    fn kind(&self) -> DatabaseKind {
        DatabaseKind::MongoDb
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            default_schema: None,
            estimated_row_counts: true,
            query_language: QueryLanguage::MongoDb,
        }
    }

    /// There is no other kind of query: the parser refuses it.
    fn only_reads(&self, _query: &str) -> bool {
        true
    }

    fn highlighter(&self) -> Option<&'static dyn Highlighter> {
        Some(&highlight::Shell)
    }

    fn server(&self, text: &str) -> Result<(String, Option<u16>), &'static str> {
        address::server(text)
    }

    fn connection_string(&self, text: &str) -> Option<Result<ConnectionString, String>> {
        address::connection_string(text)
    }

    fn check_settings(&self, settings: &MongoDbSettings) -> Result<(), String> {
        address::check(settings)
    }

    fn browse(&self, table: &Table) -> Option<String> {
        Some(shell::browse(&table.name))
    }

    async fn connect(
        &self,
        options: &ConnectionOptions,
    ) -> Result<Box<dyn Connection>, DriverError> {
        Ok(Box::new(MongoDbConnection {
            client: connect::connect(options).await?,
            named: options.database.clone(),
            database: options.database.clone(),
            is_open: true,
        }))
    }
}

struct MongoDbConnection {
    client: Client,
    /// The database in the settings of the connection.
    named: Option<String>,
    /// The database for queries. The server does not know about it.
    database: Option<String>,
    is_open: bool,
}

#[async_trait]
impl Connection for MongoDbConnection {
    fn is_open(&self) -> bool {
        self.is_open
    }

    fn current_database(&self) -> Option<&str> {
        self.database.as_deref()
    }

    async fn use_database(
        &mut self,
        name: &str,
        _cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        self.database = Some(checked(name)?.to_owned());
        Ok(())
    }

    async fn list_databases(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError> {
        let client = self.client.clone();
        // With this option a user sees the databases they have a right for,
        // even without the right to list all.
        let listing = client.list_database_names().authorized_databases(true);
        let listed = self.request(listing.into_future(), cancel).await;
        let mut names = match (listed, &self.named) {
            (Ok(names), _) => names,
            (Err(error), Some(_)) if error.kind == ErrorKind::Server => Vec::new(),
            (Err(error), _) => return Err(error),
        };
        // It works even if the user may not list it, or it is still empty.
        if let Some(named) = &self.named
            && !names.contains(named)
        {
            names.push(named.clone());
        }
        names.sort_by_cached_key(|name| {
            let is_system = SYSTEM_DATABASES.contains(&name.as_str());
            (is_system, name.to_lowercase())
        });
        Ok(names)
    }

    async fn list_tables(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Table>, DriverError> {
        let collections = self.collections(database, cancel).await?;
        let table = |(name, _)| Table { schema: None, name };
        Ok(collections.into_iter().map(table).collect())
    }

    async fn estimate_row_counts(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<TableRowCount>, DriverError> {
        let collections = self.collections(database, cancel).await?;
        // Counting a view would run its query.
        let stored = collections.into_iter().filter(|(_, is_stored)| *is_stored);
        let database = self.client.database(checked(database)?);
        let counts = stream::iter(stored).map(|(name, _)| {
            let collection = database.collection::<RawDocumentBuf>(&name);
            async move {
                match collection.estimated_document_count().await {
                    Ok(count) => Ok(Some((name, count))),
                    // The user may not be allowed to read this one.
                    Err(error) if matches!(*error.kind, Reason::Command(_)) => Ok(None),
                    Err(error) => Err(error),
                }
            }
        });
        let counts = counts.buffered(COUNTS_AT_ONCE).try_collect::<Vec<_>>();
        let counts = self.request(counts, cancel).await?.into_iter().flatten();
        let count = |(name, rows)| TableRowCount {
            table: Table { schema: None, name },
            rows: RowCount::Estimated(rows),
        };
        Ok(counts.map(count).collect())
    }

    async fn run_query(
        &mut self,
        text: &str,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let statements = shell::parse(text)?;
        for statement in &statements {
            self.run(statement, output, cancel)
                .await
                .map_err(|error| DriverError {
                    // The server does not know about lines.
                    line: (error.kind == ErrorKind::Server).then_some(statement.line),
                    ..error
                })?;
        }
        Ok(())
    }
}

impl MongoDbConnection {
    /// Waits for a short request of our own. If it is dropped, the driver
    /// closes its connection, and the server stops with it.
    async fn request<T>(
        &mut self,
        request: impl Future<Output = Result<T, Error>>,
        cancel: &CancellationToken,
    ) -> Result<T, DriverError> {
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(DriverError::cancelled()),
            result = request => result,
        };
        self.checked(result.map_err(error_for_user))
    }

    /// Ends this connection if the server is gone, so that the interface says
    /// so and opens a new one.
    fn checked<T>(&mut self, result: Result<T, DriverError>) -> Result<T, DriverError> {
        if let Err(error) = &result
            && error.kind == ErrorKind::ConnectionLost
        {
            self.is_open = false;
        }
        result
    }

    /// The names of the collections, and whether each one stores documents
    /// rather than showing those of others.
    async fn collections(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<(String, bool)>, DriverError> {
        let database = self.client.database(checked(database)?);
        let listing = async {
            let command = doc! {
                "listCollections": 1,
                "nameOnly": true,
                "authorizedCollections": true,
            };
            let cursor = database.run_cursor_command(command).await?;
            cursor.try_collect::<Vec<_>>().await
        };
        let found = self.request(listing, cancel).await?;
        let mut collections: Vec<_> = found
            .iter()
            .filter_map(|collection| {
                let name = collection.get_str("name").ok()?;
                let is_stored = collection
                    .get_str("type")
                    .is_ok_and(|kind| kind == "collection");
                (!name.starts_with("system.")).then(|| (name.to_owned(), is_stored))
            })
            .collect();
        collections.sort_by_cached_key(|(name, _)| name.to_lowercase());
        Ok(collections)
    }

    async fn run(
        &mut self,
        statement: &Statement,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        let database = statement.database.as_ref().or(self.database.as_ref());
        let Some(database) = database.cloned() else {
            return Err(DriverError::new(
                ErrorKind::Server,
                "Choose a database above the query first.",
            ));
        };
        let database = self.client.database(checked(&database)?);
        // The server stops a query by the session it runs in, so each query has
        // its own.
        let client = self.client.clone();
        let mut session = self
            .request(client.start_session().into_future(), cancel)
            .await?;
        let id = session.id().clone();

        let mut query = Box::pin(execute(statement, &database, &mut session, output));
        tokio::select! {
            biased;
            () = cancel.cancelled() => {}
            result = &mut query => {
                drop(query);
                return self.checked(result);
            }
        }
        let stop = async {
            let admin = client.database("admin");
            let mut command = admin.run_command(doc! { "killSessions": [id] });
            // Where the query went.
            if let Some(criteria) = client.selection_criteria() {
                command = command.selection_criteria(criteria.clone());
            }
            let stopped = command.await;
            if stopped.is_ok() {
                // It ends once the server has stopped it.
                let _ = (&mut query).await;
            }
        };
        let _ = timeout(CANCEL_TIMEOUT, stop).await;
        // If the server did not confirm it, this closes the connection of the
        // query. The server stops a query whose client is gone.
        drop(query);
        Err(DriverError::cancelled())
    }
}

/// The driver panics on an empty name.
fn checked(database: &str) -> Result<&str, DriverError> {
    match database.is_empty() || database.contains(['/', '\\', '.', ' ', '"', '$', '\0']) {
        false => Ok(database),
        true => Err(DriverError::new(
            ErrorKind::Server,
            "This cannot be the name of a database.",
        )),
    }
}

async fn execute(
    statement: &Statement,
    database: &mongodb::Database,
    session: &mut ClientSession,
    output: &mut QueryOutput,
) -> Result<(), DriverError> {
    let options = &statement.options;
    let collection = || match &statement.collection {
        Some(name) => Ok(database.collection::<RawDocumentBuf>(name)),
        None => Err(DriverError::new(
            ErrorKind::Server,
            "This needs a collection.",
        )),
    };
    let collation = collation(options)?;
    match &statement.action {
        Action::Find(filter) => {
            let cursor = find(&collection()?, filter, options, collation)
                .session(&mut *session)
                .await
                .map_err(error_for_user)?;
            documents(cursor, session, output).await
        }
        Action::FindOne(filter) => {
            let options = Options {
                limit: Some(1),
                ..options.clone()
            };
            let cursor = find(&collection()?, filter, &options, collation)
                .session(&mut *session)
                .await
                .map_err(error_for_user)?;
            documents(cursor, session, output).await
        }
        Action::Aggregate(stages) => {
            let stages = stages.clone();
            // The same options, for two types that share no trait.
            macro_rules! aggregate {
                ($target:expr) => {
                    $target
                        .aggregate(stages)
                        .batch_size(options.batch_size.unwrap_or(BATCH_SIZE))
                        .optional(options.allow_disk_use, |query, value| {
                            query.allow_disk_use(value)
                        })
                        .optional(options.max_time, |query, time| query.max_time(time))
                        .optional(options.comment.clone(), |query, value| query.comment(value))
                        .optional(options.variables.clone(), |query, value| {
                            query.let_vars(value)
                        })
                        .optional(hint(options), |query, value| query.hint(value))
                        .optional(collation, |query, value| query.collation(value))
                        .with_type::<RawDocumentBuf>()
                        .session(&mut *session)
                        .await
                };
            }
            let cursor = match statement.collection {
                Some(_) => aggregate!(collection()?),
                None => aggregate!(database),
            };
            documents(cursor.map_err(error_for_user)?, session, output).await
        }
        Action::Count(filter) => {
            let count = collection()?
                .count_documents(filter.clone())
                .optional(options.skip, |query, value| query.skip(value))
                .optional(
                    options.limit.and_then(|limit| u64::try_from(limit).ok()),
                    |query, value| query.limit(value),
                )
                .optional(options.max_time, |query, time| query.max_time(time))
                .optional(options.comment.clone(), |query, value| query.comment(value))
                .optional(hint(options), |query, value| query.hint(value))
                .optional(collation, |query, value| query.collation(value))
                .session(session)
                .await
                .map_err(error_for_user)?;
            count_table(count, output).await
        }
        Action::EstimatedCount => {
            let count = collection()?.estimated_document_count().await;
            count_table(count.map_err(error_for_user)?, output).await
        }
        Action::Distinct(field, filter) => {
            let values = collection()?
                .distinct(field, filter.clone())
                .session(session)
                .await
                .map_err(error_for_user)?;
            output.start_table(vec![column(field)]).await?;
            for value in values {
                let raw = RawBson::try_from(value).map_err(|_| {
                    DriverError::new(ErrorKind::Internal, "A value could not be read.")
                })?;
                output
                    .row(vec![value::value(raw.as_raw_bson_ref())?])
                    .await?;
            }
            Ok(())
        }
    }
}

fn find<'a>(
    collection: &'a Collection<RawDocumentBuf>,
    filter: &BsonDocument,
    options: &Options,
    collation: Option<Collation>,
) -> mongodb::action::Find<'a, RawDocumentBuf> {
    collection
        .find(filter.clone())
        .batch_size(options.batch_size.unwrap_or(BATCH_SIZE))
        .optional(options.projection.clone(), |query, value| {
            query.projection(value)
        })
        .optional(options.sort.clone(), |query, value| query.sort(value))
        .optional(options.skip, |query, value| query.skip(value))
        .optional(options.limit, |query, value| query.limit(value))
        .optional(options.allow_disk_use, |query, value| {
            query.allow_disk_use(value)
        })
        .optional(options.max_time, |query, time| query.max_time(time))
        .optional(options.comment.clone(), |query, value| query.comment(value))
        .optional(options.variables.clone(), |query, value| {
            query.let_vars(value)
        })
        .optional(hint(options), |query, value| query.hint(value))
        .optional(collation, |query, value| query.collation(value))
}

fn hint(options: &Options) -> Option<Hint> {
    match options.hint.clone()? {
        Bson::Document(keys) => Some(Hint::Keys(keys)),
        Bson::String(name) => Some(Hint::Name(name)),
        _ => None,
    }
}

fn collation(options: &Options) -> Result<Option<Collation>, DriverError> {
    let Some(document) = &options.collation else {
        return Ok(None);
    };
    match read_collation(document) {
        Some(collation) => Ok(Some(collation)),
        None => Err(DriverError::new(
            ErrorKind::Server,
            "The collation is not right. It is written as { locale: \"en\", strength: 2 }.",
        )),
    }
}

fn read_collation(document: &BsonDocument) -> Option<Collation> {
    let mut collation = Collation::default();
    for (key, value) in document {
        match key.as_str() {
            "locale" => collation.locale = value.as_str()?.to_owned(),
            "strength" => {
                let strength = u32::try_from(value.as_i32()?).ok()?;
                collation.strength = Some(CollationStrength::try_from(strength).ok()?);
            }
            "caseLevel" => collation.case_level = Some(value.as_bool()?),
            "caseFirst" => collation.case_first = Some(value.as_str()?.parse().ok()?),
            "numericOrdering" => collation.numeric_ordering = Some(value.as_bool()?),
            "alternate" => collation.alternate = Some(value.as_str()?.parse().ok()?),
            "maxVariable" => collation.max_variable = Some(value.as_str()?.parse().ok()?),
            "normalization" => collation.normalization = Some(value.as_bool()?),
            "backwards" => collation.backwards = Some(value.as_bool()?),
            _ => return None,
        }
    }
    (!collation.locale.is_empty()).then_some(collation)
}

fn column(name: &str) -> Column {
    Column {
        name: name.to_owned(),
        type_name: String::new(),
    }
}

async fn count_table(count: u64, output: &mut QueryOutput) -> Result<(), DriverError> {
    output.start_table(vec![column("count")]).await?;
    let count = i64::try_from(count).unwrap_or(i64::MAX);
    output.row(vec![Value::Int(count)]).await?;
    Ok(())
}

async fn documents(
    mut cursor: SessionCursor<RawDocumentBuf>,
    session: &mut ClientSession,
    output: &mut QueryOutput,
) -> Result<(), DriverError> {
    output.start_documents().await?;
    // Past the limit, dropping the cursor tells the server to forget it.
    while !output.row_limit_reached() {
        let more = {
            let mut advancing = pin!(cursor.advance(session));
            loop {
                tokio::select! {
                    biased;
                    more = &mut advancing => break more,
                    () = output.batch_due() => output.flush().await?,
                }
            }
        };
        if !more.map_err(error_for_user)? {
            break;
        }
        output.document(value::document(cursor.current())?).await?;
    }
    Ok(())
}

/// For an error after connecting.
fn error_for_user(error: Error) -> DriverError {
    match error.kind.as_ref() {
        Reason::Command(command) => DriverError {
            code: u32::try_from(command.code).ok(),
            ..DriverError::new(ErrorKind::Server, command.message.clone())
        },
        Reason::Io(cause) => DriverError::new(ErrorKind::ConnectionLost, cause.to_string()),
        Reason::ServerSelection { .. } => DriverError::new(
            ErrorKind::ConnectionLost,
            "The server cannot be reached any more.",
        ),
        Reason::ConnectionPoolCleared { .. } | Reason::Shutdown => {
            DriverError::new(ErrorKind::ConnectionLost, "The connection was lost.")
        }
        Reason::Authentication { .. } => DriverError::new(
            ErrorKind::ConnectionLost,
            "The server no longer accepts the user name or the password.",
        ),
        _ => DriverError::new(ErrorKind::Server, error.to_string()),
    }
}
