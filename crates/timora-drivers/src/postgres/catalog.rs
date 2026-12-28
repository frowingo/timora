//! The queries behind the explorer, and how to read their rows.

use timora_core::{DriverError, ErrorKind, RowCount, Table, TableRowCount};

use super::link::TextRow;

pub(super) const DEFAULT_SCHEMA: &str = "public";

/// Databases that this user may open, and the current one.
pub(super) const DATABASES: &str = "SELECT datname FROM pg_database \
     WHERE datallowconn AND NOT datistemplate AND has_database_privilege(oid, 'CONNECT') \
     OR datname = current_database() ORDER BY datname";

/// The schemas `n` that are not the server's own.
pub(super) const OWN_SCHEMAS: &str = "n.nspname NOT IN ('pg_catalog', 'information_schema') \
     AND n.nspname !~ '^pg_(toast|temp)'";

/// Tables, also partitioned and foreign ones.
pub(super) const TABLE_KINDS: &str = "c.relkind IN ('r', 'p', 'f')";

pub(super) fn tables() -> String {
    format!(
        "SELECT n.nspname, c.relname FROM pg_class c \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE {TABLE_KINDS} AND {OWN_SCHEMAS} ORDER BY n.nspname, c.relname"
    )
}

/// Leaves out tables that were never analysed. Before version 14 they had 0.
pub(super) fn row_counts() -> String {
    format!(
        "SELECT n.nspname, c.relname, c.reltuples::bigint FROM pg_class c \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE {TABLE_KINDS} AND {OWN_SCHEMAS} AND (c.reltuples > 0 OR c.reltuples = 0 \
         AND current_setting('server_version_num')::int >= 140000) \
         ORDER BY n.nspname, c.relname"
    )
}

pub(super) fn identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Text in a statement. The form with `E` means the same whatever the settings are.
pub(super) fn literal(text: &str) -> String {
    let quoted = text.replace('\'', "''");
    match quoted.contains('\\') {
        true => format!("E'{}'", quoted.replace('\\', "\\\\")),
        false => format!("'{quoted}'"),
    }
}

pub(super) fn name(table: &Table) -> String {
    let schema = table.schema.as_deref().unwrap_or(DEFAULT_SCHEMA);
    format!("{}.{}", identifier(schema), identifier(&table.name))
}

/// Whether the relation `c` in the schema `n` is this one.
pub(super) fn is_relation(table: &Table) -> String {
    let schema = table.schema.as_deref().unwrap_or(DEFAULT_SCHEMA);
    format!(
        "n.nspname = {} AND c.relname = {}",
        literal(schema),
        literal(&table.name)
    )
}

pub(super) fn select_top(table: &Table) -> String {
    format!("SELECT *\nFROM {}\nLIMIT 100", name(table))
}

pub(super) fn database(row: TextRow) -> Result<String, DriverError> {
    match <[_; 1]>::try_from(row) {
        Ok([Some(name)]) => Ok(name),
        _ => Err(unexpected()),
    }
}

pub(super) fn table(row: TextRow) -> Result<Table, DriverError> {
    match <[_; 2]>::try_from(row) {
        Ok([Some(schema), Some(name)]) => Ok(Table {
            schema: Some(schema),
            name,
        }),
        _ => Err(unexpected()),
    }
}

pub(super) fn row_count(mut row: TextRow) -> Result<TableRowCount, DriverError> {
    let rows = row.pop().flatten().ok_or_else(unexpected)?;
    Ok(TableRowCount {
        table: table(row)?,
        rows: RowCount::Estimated(rows.parse().map_err(|_| unexpected())?),
    })
}

pub(super) fn unexpected() -> DriverError {
    DriverError::new(
        ErrorKind::Internal,
        "PostgreSQL described its objects in an unexpected form.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_text_cannot_break_out_of_the_query() {
        assert_eq!(identifier("a\"; DROP"), "\"a\"\"; DROP\"");
        assert_eq!(literal("it's"), "'it''s'");
        assert_eq!(literal(r"\'; DROP"), r"E'\\''; DROP'");
    }
}
