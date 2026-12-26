//! The queries behind the explorer.

use rusqlite::{Connection, Params, Row};
use timora_core::{ColumnDesign, DbObject, DriverError, ErrorKind, Folder, Table, TableDesign};

use super::failed;

/// Virtual tables are listed, but not the tables they keep their data in.
const TABLES: &str = "SELECT name FROM pragma_table_list \
     WHERE schema = 'main' AND type IN ('table', 'virtual') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
     ORDER BY name COLLATE NOCASE";

const VIEWS: &str = "SELECT name, '' FROM main.sqlite_schema WHERE type = 'view' \
     ORDER BY name COLLATE NOCASE";

const TRIGGERS: &str = "SELECT name, '' FROM main.sqlite_schema \
     WHERE type = 'trigger' AND tbl_name = ?1 COLLATE NOCASE ORDER BY name COLLATE NOCASE";

const INDEXES: &str = "SELECT l.name, iif(l.\"unique\", 'unique ', '') || '(' || \
     (SELECT group_concat(coalesce(name, 'expression'), ', ' ORDER BY seqno) \
     FROM pragma_index_info(l.name, 'main')) || ')' || iif(l.partial, ', partial', '') \
     FROM pragma_index_list(?1, 'main') l ORDER BY l.name COLLATE NOCASE";

/// Keys have no names that SQLite would tell, so the columns stand for them.
const KEYS: &str = "SELECT name, detail FROM ( \
     SELECT 1 AS kind, 0 AS id, group_concat(name, ', ' ORDER BY pk) AS name, \
     'primary key' AS detail FROM pragma_table_xinfo(?1, 'main') WHERE pk > 0 \
     UNION ALL SELECT 2, l.seq, \
     (SELECT group_concat(name, ', ' ORDER BY seqno) FROM pragma_index_info(l.name, 'main')), \
     'unique' FROM pragma_index_list(?1, 'main') l WHERE l.origin = 'u' \
     UNION ALL SELECT 3, id, group_concat(\"from\", ', ' ORDER BY seq), 'foreign key to ' || \
     \"table\" || coalesce(' (' || group_concat(\"to\", ', ' ORDER BY seq) || ')', '') \
     FROM pragma_foreign_key_list(?1, 'main') GROUP BY id, \"table\") \
     WHERE name IS NOT NULL ORDER BY kind, name";

/// `INTEGER PRIMARY KEY` is the number of the row, which is never NULL although SQLite
/// does not say so.
const COLUMNS: &str = "SELECT c.name, c.type, c.pk, \
     NOT (c.\"notnull\" OR c.pk > 0 AND c.type = 'INTEGER' COLLATE NOCASE AND \
     (SELECT max(pk) FROM pragma_table_xinfo(?1, 'main')) = 1), c.dflt_value, c.hidden \
     FROM pragma_table_xinfo(?1, 'main') c WHERE c.hidden <> 1 ORDER BY c.cid";

/// A column as SQLite describes it.
pub(super) struct Column {
    pub name: String,
    /// As it was declared. Can be empty.
    pub type_name: String,
    pub in_primary_key: bool,
    pub nullable: bool,
    default: Option<String>,
    pub is_generated: bool,
}

pub(super) fn identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub(super) fn fetch<T>(
    connection: &Connection,
    sql: &str,
    params: impl Params,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, DriverError> {
    let mut statement = connection.prepare(sql).map_err(failed)?;
    let rows = statement.query_map(params, read).map_err(failed)?;
    rows.collect::<Result<_, _>>().map_err(failed)
}

pub(super) fn tables(connection: &Connection) -> Result<Vec<Table>, DriverError> {
    fetch(connection, TABLES, [], |row| {
        Ok(Table {
            schema: None,
            name: row.get(0)?,
        })
    })
}

pub(super) fn objects(
    connection: &Connection,
    owner: Option<&str>,
    folder: Folder,
) -> Result<Vec<DbObject>, DriverError> {
    let object = |row: &Row<'_>| {
        Ok(DbObject {
            schema: None,
            name: row.get(0)?,
            detail: row.get(1)?,
        })
    };
    match (folder, owner) {
        (Folder::Views, None) => fetch(connection, VIEWS, [], object),
        (Folder::Columns, Some(owner)) => {
            let columns = columns(connection, owner)?.into_iter();
            Ok(columns.map(Column::object).collect())
        }
        (Folder::Keys, Some(owner)) => fetch(connection, KEYS, [owner], object),
        (Folder::Triggers, Some(owner)) => fetch(connection, TRIGGERS, [owner], object),
        (Folder::Indexes, Some(owner)) => fetch(connection, INDEXES, [owner], object),
        _ => Err(DriverError::unsupported("listing these objects")),
    }
}

pub(super) fn design(connection: &Connection, table: &str) -> Result<TableDesign, DriverError> {
    let columns = columns(connection, table)?.into_iter();
    let columns = columns.map(|column| ColumnDesign {
        name: column.name,
        type_name: column.type_name,
        primary_key: column.in_primary_key,
        nullable: column.nullable,
        default: column.default,
        detail: match column.is_generated {
            true => "Generated".into(),
            false => String::new(),
        },
    });
    Ok(TableDesign {
        columns: columns.collect(),
        note: None,
    })
}

/// The columns of a table or view. Every one has some, so none means that it is gone.
pub(super) fn columns(connection: &Connection, table: &str) -> Result<Vec<Column>, DriverError> {
    let columns = fetch(connection, COLUMNS, [table], |row| {
        Ok(Column {
            name: row.get(0)?,
            type_name: row.get(1)?,
            in_primary_key: row.get::<_, i64>(2)? > 0,
            nullable: row.get(3)?,
            default: row.get(4)?,
            is_generated: row.get::<_, i64>(5)? > 1,
        })
    })?;
    match columns.is_empty() {
        true => Err(DriverError::new(
            ErrorKind::Server,
            "The table is not there any more.",
        )),
        false => Ok(columns),
    }
}

impl Column {
    fn object(self) -> DbObject {
        let parts = [
            self.type_name.as_str(),
            if self.nullable { "null" } else { "not null" },
            if self.in_primary_key {
                "primary key"
            } else {
                ""
            },
        ];
        let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
        DbObject {
            schema: None,
            detail: parts.join(", "),
            name: self.name,
        }
    }
}
