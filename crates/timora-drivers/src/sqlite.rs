//! SQLite, through `rusqlite`. See `docs/decisions/0020-sqlite.md`.

mod catalog;
mod edit;
mod highlight;
mod reads;
mod scanner;
mod script;
mod worker;

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use timora_core::{
    Capabilities, Connection, ConnectionOptions, DatabaseKind, DbObject, Driver, DriverError,
    EditableRows, ErrorKind, Folder, FolderParent, Highlighter, QueryLanguage, QueryOutput,
    RowChanges, RowsRequest, Saved, Table, TableDesign, Unconditional, WantedNames,
};
use tokio_util::sync::CancellationToken;

use crate::sql::{self, Dialect};

use worker::Worker;

/// What SQLite calls the file of a connection. Others are only there after `ATTACH`, in
/// that session.
const MAIN: &str = "main";

/// The driver for SQLite.
pub struct Sqlite;

#[async_trait]
impl Driver for Sqlite {
    fn kind(&self) -> DatabaseKind {
        DatabaseKind::Sqlite
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            default_schema: None,
            // SQLite would have to count every row.
            estimated_row_counts: false,
            query_language: QueryLanguage::Sql,
            queries_one_table: false,
            edits_rows: true,
            charges_for_queries: false,
        }
    }

    fn only_reads(&self, query: &str) -> bool {
        reads::only_reads(query)
    }

    fn unconditional(&self, query: &str) -> Vec<Unconditional> {
        sql::unconditional::find(query, &scanner::tokens(query), Dialect::default())
    }

    fn format(&self, query: &str) -> Option<String> {
        Some(sql::format::format(
            query,
            Dialect::default(),
            scanner::tokens,
        ))
    }

    fn names_at(&self, query: &str, cursor: usize) -> Option<WantedNames> {
        sql::complete::wanted(query, cursor, Dialect::default(), scanner::tokens)
    }

    fn quoted(&self, name: &str) -> String {
        highlight::quoted(name)
    }

    fn highlighter(&self) -> Option<&'static dyn Highlighter> {
        Some(&highlight::SqliteSql)
    }

    /// The path of the file, with the home folder instead of `~`.
    fn server(&self, text: &str) -> Result<(String, Option<u16>), &'static str> {
        let text = text.trim();
        let path = match text.strip_prefix("~/") {
            Some(rest) => std::env::home_dir().map(|home| home.join(rest)),
            None => Some(PathBuf::from(text)),
        };
        // Relative to what would depend on how Timora was started.
        path.filter(|path| path.is_absolute())
            .and_then(|path| Some((path.to_str()?.to_owned(), None)))
            .ok_or("Enter the whole path of the file.")
    }

    fn browse(&self, table: &Table) -> Option<String> {
        let name = catalog::identifier(&table.name);
        Some(format!("SELECT *\nFROM {name}\nLIMIT 100"))
    }

    fn folders(&self, parent: FolderParent) -> &'static [Folder] {
        match parent {
            FolderParent::Database => &[Folder::Tables, Folder::Views],
            FolderParent::ObjectIn(Folder::Tables) => &[
                Folder::Columns,
                Folder::Keys,
                Folder::Triggers,
                Folder::Indexes,
            ],
            FolderParent::ObjectIn(Folder::Views) => &[Folder::Columns, Folder::Triggers],
            _ => &[],
        }
    }

    async fn connect(
        &self,
        options: &ConnectionOptions,
    ) -> Result<Box<dyn Connection>, DriverError> {
        let worker = Worker::open(Path::new(&options.host)).await?;
        Ok(Box::new(SqliteConnection { worker }))
    }
}

struct SqliteConnection {
    worker: Worker,
}

#[async_trait]
impl Connection for SqliteConnection {
    fn is_open(&self) -> bool {
        self.worker.is_open()
    }

    fn current_database(&self) -> Option<&str> {
        Some(MAIN)
    }

    async fn use_database(
        &mut self,
        name: &str,
        _cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        only_main(name)
    }

    async fn list_databases(
        &mut self,
        _cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError> {
        Ok(vec![MAIN.into()])
    }

    async fn list_tables(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Table>, DriverError> {
        only_main(database)?;
        self.worker
            .run(cancel, |connection, _| catalog::tables(connection))
            .await
    }

    async fn list_objects(
        &mut self,
        database: &str,
        owner: Option<&Table>,
        folder: Folder,
        cancel: &CancellationToken,
    ) -> Result<Vec<DbObject>, DriverError> {
        only_main(database)?;
        let owner = owner.map(|owner| owner.name.clone());
        self.worker
            .run(cancel, move |connection, _| {
                catalog::objects(connection, owner.as_deref(), folder)
            })
            .await
    }

    async fn describe_table(
        &mut self,
        database: &str,
        table: &Table,
        cancel: &CancellationToken,
    ) -> Result<TableDesign, DriverError> {
        only_main(database)?;
        let name = table.name.clone();
        self.worker
            .run(cancel, move |connection, _| {
                catalog::design(connection, &name)
            })
            .await
    }

    async fn read_rows(
        &mut self,
        request: &RowsRequest,
        cancel: &CancellationToken,
    ) -> Result<EditableRows, DriverError> {
        only_main(&request.database)?;
        let request = request.clone();
        self.worker
            .run(cancel, move |connection, _| {
                edit::read(connection, &request)
            })
            .await
    }

    /// All changes or none, in one transaction.
    async fn save_rows(&mut self, changes: &RowChanges, cancel: &CancellationToken) -> Saved {
        let changes = changes.clone();
        let saved = match only_main(&changes.database) {
            Ok(()) => {
                let save =
                    move |connection: &mut _, cancel: &_| edit::save(connection, &changes, cancel);
                self.worker.run(cancel, save).await
            }
            Err(error) => Err(error),
        };
        match saved {
            Ok(count) => Saved { count, error: None },
            Err(error) => Saved {
                count: 0,
                error: Some(error),
            },
        }
    }

    async fn run_query(
        &mut self,
        text: &str,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        script::run(&mut self.worker, text, output, cancel).await
    }
}

fn only_main(database: &str) -> Result<(), DriverError> {
    match database {
        MAIN => Ok(()),
        _ => Err(DriverError::new(
            ErrorKind::Unsupported,
            "A connection to SQLite is for one file. Add a connection for the other one, or write \
             the name of an attached database before the table.",
        )),
    }
}

/// An error of SQLite while the connection stays usable.
fn failed(error: rusqlite::Error) -> DriverError {
    use rusqlite::{Error, ErrorCode};
    let (code, message) = match error {
        Error::SqliteFailure(code, message) => {
            let message = message.unwrap_or_else(|| code.to_string());
            (Some(code), message)
        }
        Error::SqlInputError { error, msg, .. } => (Some(error), msg),
        other => (None, other.to_string()),
    };
    match code.map(|code| code.code) {
        Some(ErrorCode::OperationInterrupted) => DriverError::cancelled(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => DriverError {
            code: code.map(|code| code.extended_code.get().unsigned_abs()),
            ..DriverError::new(
                ErrorKind::Server,
                format!("Another program or tab is using the database: {message}"),
            )
        },
        _ => DriverError {
            code: code.map(|code| code.extended_code.get().unsigned_abs()),
            ..DriverError::new(ErrorKind::Server, message)
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_named_by_its_whole_path() {
        let home = std::env::home_dir().unwrap();
        let in_home = home.join("a b.db").to_str().unwrap().to_owned();
        assert_eq!(Sqlite.server(" ~/a b.db "), Ok((in_home.clone(), None)));
        assert_eq!(Sqlite.server(&in_home), Ok((in_home.clone(), None)));
        for text in ["a.db", "./a.db", "~a.db", ":memory:", "file:/a.db"] {
            assert!(Sqlite.server(text).is_err(), "{text}");
        }
    }
}
