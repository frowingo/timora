//! The queries behind the explorer, and how to read their rows.

use timora_core::{DriverError, ErrorKind, Row, RowCount, Scope, Table, TableRowCount, Value};

/// Databases that are online and that this user may open.
pub(super) const DATABASES: &str = "SELECT name FROM sys.databases \
    WHERE state = 0 AND HAS_DBACCESS(name) = 1 ORDER BY name";

pub(super) const CURRENT_DATABASE: &str = "SELECT DB_NAME()";

pub(super) fn use_database(name: &str) -> String {
    format!("USE {}", identifier(name))
}

/// Leaves out the schemas every database has and hardly anyone uses: those of
/// the fixed roles (from id 16384), the system's, and an empty `guest`.
pub(super) fn schemas(database: &str) -> String {
    let database = identifier(database);
    format!(
        "SELECT s.name FROM {database}.sys.schemas s \
         WHERE s.schema_id < 16384 AND s.name NOT IN ('sys', 'INFORMATION_SCHEMA') \
         AND (s.name <> 'guest' OR EXISTS \
         (SELECT 1 FROM {database}.sys.tables t WHERE t.schema_id = s.schema_id)) \
         ORDER BY s.name"
    )
}

pub(super) fn tables(scope: &Scope) -> String {
    let database = identifier(&scope.database);
    format!(
        "SELECT s.name, t.name FROM {database}.sys.tables t \
         JOIN {database}.sys.schemas s ON s.schema_id = t.schema_id \
         WHERE t.is_ms_shipped = 0{} ORDER BY s.name, t.name",
        in_schema(scope)
    )
}

pub(super) fn row_counts(scope: &Scope) -> String {
    let database = identifier(&scope.database);
    // Index 0 is a table without a clustered index and 1 is the clustered
    // index. Others would count the same rows again.
    format!(
        "SELECT s.name, t.name, SUM(p.rows) FROM {database}.sys.tables t \
         JOIN {database}.sys.schemas s ON s.schema_id = t.schema_id \
         JOIN {database}.sys.partitions p ON p.object_id = t.object_id AND p.index_id IN (0, 1) \
         WHERE t.is_ms_shipped = 0{} GROUP BY s.name, t.name ORDER BY s.name, t.name",
        in_schema(scope)
    )
}

fn in_schema(scope: &Scope) -> String {
    match &scope.schema {
        Some(schema) => format!(" AND s.name = {}", literal(schema)),
        None => String::new(),
    }
}

fn identifier(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

fn literal(text: &str) -> String {
    format!("N'{}'", text.replace('\'', "''"))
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

fn unexpected() -> DriverError {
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
        assert_eq!(literal("it's"), "N'it''s'");
    }
}
