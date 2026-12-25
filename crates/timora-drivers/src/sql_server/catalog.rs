//! The queries behind the explorer, and how to read their rows.

use timora_core::{DriverError, ErrorKind, Row, RowCount, Table, TableRowCount, Value};

/// The database that knows the others.
pub(super) const MASTER: &str = "master";

/// The current database and what kind of server this is.
pub(super) const ABOUT_CONNECTION: &str =
    "SELECT DB_NAME(), CAST(SERVERPROPERTY('EngineEdition') AS int)";

/// Databases that are online and that this user may open.
///
/// With `one_database` the server cannot say what the user may do in another
/// one, and a paused one starts when it is opened. So it is all of them. Other
/// databases than `master` do not know them all, and name only themselves.
pub(super) fn databases(one_database: bool) -> &'static str {
    match one_database {
        false => {
            "SELECT name FROM sys.databases \
             WHERE state = 0 AND HAS_DBACCESS(name) = 1 ORDER BY name"
        }
        true => {
            "SELECT name FROM sys.databases \
             WHERE DB_NAME() = N'master' OR name = DB_NAME() ORDER BY name"
        }
    }
}

/// Leads to the views of a database from any other.
pub(super) fn path(database: &str) -> String {
    format!("{}.", identifier(database))
}

pub(super) fn use_database(name: &str) -> String {
    format!("USE {}", identifier(name))
}

pub(super) fn tables(path: &str) -> String {
    format!(
        "SELECT s.name, t.name FROM {path}sys.tables t \
         JOIN {path}sys.schemas s ON s.schema_id = t.schema_id \
         WHERE t.is_ms_shipped = 0 ORDER BY s.name, t.name"
    )
}

pub(super) fn row_counts(path: &str) -> String {
    // Index 0 is a table without a clustered index and 1 is the clustered
    // index. Others would count the same rows again.
    format!(
        "SELECT s.name, t.name, SUM(p.rows) FROM {path}sys.tables t \
         JOIN {path}sys.schemas s ON s.schema_id = t.schema_id \
         JOIN {path}sys.partitions p ON p.object_id = t.object_id AND p.index_id IN (0, 1) \
         WHERE t.is_ms_shipped = 0 GROUP BY s.name, t.name ORDER BY s.name, t.name"
    )
}

pub(super) fn identifier(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

/// Unicode text in a statement.
pub(super) fn literal(text: &str) -> String {
    // A backslash at the end of a line would join it with the next one. Two parts
    // together are cut after 4,000 characters unless one is of the type without a limit.
    let parts = |line_end: &str| text.contains(&format!("\\{line_end}"));
    let quoted = text.replace('\'', "''");
    if !parts("\n") && !parts("\r") {
        return format!("N'{quoted}'");
    }
    let quoted = quoted
        .replace("\\\r", "\\' + N'\r")
        .replace("\\\n", "\\' + N'\n");
    format!("(CAST(N'' AS nvarchar(max)) + N'{quoted}')")
}

pub(super) fn select_top(table: &Table) -> String {
    let name = identifier(&table.name);
    match &table.schema {
        Some(schema) => format!("SELECT TOP (100) *\nFROM {}.{name}", identifier(schema)),
        None => format!("SELECT TOP (100) *\nFROM {name}"),
    }
}

pub(super) fn name(row: Row) -> Result<String, DriverError> {
    match <[Value; 1]>::try_from(row) {
        Ok([Value::Text(name)]) => Ok(name),
        _ => Err(unexpected()),
    }
}

pub(super) fn table(row: Row) -> Result<Table, DriverError> {
    match <[Value; 2]>::try_from(row) {
        Ok([Value::Text(schema), Value::Text(name)]) => Ok(Table {
            schema: Some(schema),
            name,
        }),
        _ => Err(unexpected()),
    }
}

pub(super) fn row_count(mut row: Row) -> Result<TableRowCount, DriverError> {
    let Some(Value::Int(rows)) = row.pop() else {
        return Err(unexpected());
    };
    Ok(TableRowCount {
        table: table(row)?,
        rows: RowCount::Estimated(u64::try_from(rows).unwrap_or(0)),
    })
}

pub(super) fn unexpected() -> DriverError {
    DriverError::new(
        ErrorKind::Internal,
        "SQL Server described its objects in an unexpected form.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_break_out_of_the_query() {
        assert_eq!(identifier("a]; DROP TABLE b --"), "[a]]; DROP TABLE b --]");
    }
}
