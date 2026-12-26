//! The queries behind the explorer, and how to read their rows.

use timora_core::{
    ColumnDesign, DbObject, DriverError, ErrorKind, Folder, FolderParent, Row, RowCount, Table,
    TableRowCount, Value,
};

pub(super) const DATABASES: &str =
    "SELECT schema_name FROM information_schema.schemata ORDER BY schema_name";

pub(super) const CURRENT_DATABASE: &str = "SELECT DATABASE()";

/// MySQL knows checks since 8.0.16. Before, there is no such view.
pub(super) const NO_SUCH_VIEW: u32 = 1109;

pub(super) fn folders(parent: FolderParent) -> &'static [Folder] {
    use Folder as F;
    match parent {
        FolderParent::Database => &[F::Tables, F::Views, F::Procedures, F::Functions, F::Events],
        FolderParent::ObjectIn(F::Tables) => {
            &[F::Columns, F::Keys, F::Constraints, F::Triggers, F::Indexes]
        }
        FolderParent::ObjectIn(F::Views) => &[F::Columns],
        FolderParent::ObjectIn(F::Procedures | F::Functions) => &[F::Parameters],
        _ => &[],
    }
}

pub(super) fn identifier(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// The full name of a table.
pub(super) fn path(database: &str, table: &Table) -> String {
    format!("{}.{}", identifier(database), identifier(&table.name))
}

/// Text in a statement. Whether a backslash has a meaning depends on the session, so text with one
/// is written as bytes.
pub(super) fn literal(text: &str) -> String {
    match text.contains('\\') {
        true => format!("_utf8mb4 {}", bytes(text.as_bytes())),
        false => format!("'{}'", text.replace('\'', "''")),
    }
}

pub(super) fn bytes(bytes: &[u8]) -> String {
    let digits = bytes.iter().map(|byte| format!("{byte:02X}"));
    format!("X'{}'", digits.collect::<String>())
}

/// Tables that have rows of their own, and those the server makes up, such as in
/// `information_schema`.
const IS_TABLE: &str = "table_type NOT IN ('VIEW', 'SEQUENCE')";

pub(super) fn tables(database: &str) -> String {
    format!(
        "SELECT table_name FROM information_schema.tables \
         WHERE table_schema = {} AND {IS_TABLE} ORDER BY table_name",
        literal(database)
    )
}

pub(super) fn row_counts(database: &str) -> String {
    format!(
        "SELECT table_name, table_rows FROM information_schema.tables \
         WHERE table_schema = {} AND {IS_TABLE} AND table_rows IS NOT NULL",
        literal(database)
    )
}

/// Selects two columns: the name and a few words. `None` for a folder that lists nothing.
pub(super) fn objects(database: &str, owner: Option<&Table>, folder: Folder) -> Option<String> {
    let database = literal(database);
    let Some(owner) = owner else {
        return Some(match folder {
            Folder::Views => format!(
                "SELECT table_name, '' FROM information_schema.views \
                 WHERE table_schema = {database} ORDER BY table_name"
            ),
            Folder::Procedures | Folder::Functions => {
                let (kind, detail) = match folder {
                    Folder::Procedures => ("PROCEDURE", "''"),
                    _ => ("FUNCTION", "CONCAT('returns ', dtd_identifier)"),
                };
                format!(
                    "SELECT routine_name, {detail} FROM information_schema.routines \
                     WHERE routine_schema = {database} AND routine_type = '{kind}' \
                     ORDER BY routine_name"
                )
            }
            Folder::Events => format!(
                "SELECT event_name, CONCAT(CASE event_type WHEN 'RECURRING' \
                 THEN CONCAT('every ', interval_value, ' ', LOWER(interval_field)) \
                 ELSE CONCAT('at ', execute_at) END, \
                 CASE status WHEN 'ENABLED' THEN '' ELSE ', disabled' END) \
                 FROM information_schema.events WHERE event_schema = {database} \
                 ORDER BY event_name"
            ),
            _ => return None,
        });
    };
    let name = literal(&owner.name);
    let is_owner = format!("table_schema = {database} AND table_name = {name}");
    Some(match folder {
        Folder::Columns => format!(
            "SELECT column_name, CONCAT(column_type, \
             IF(is_nullable = 'YES', ', null', ', not null'), \
             IF(column_key = 'PRI', ', primary key', '')) \
             FROM information_schema.columns WHERE {is_owner} ORDER BY ordinal_position"
        ),
        Folder::Keys => format!(
            "SELECT c.constraint_name, CONCAT(LOWER(c.constraint_type), ' (', \
             GROUP_CONCAT(k.column_name ORDER BY k.ordinal_position SEPARATOR ', '), ')', \
             IFNULL(CONCAT(' to ', MAX(k.referenced_table_name)), '')) \
             FROM information_schema.table_constraints c \
             JOIN information_schema.key_column_usage k \
             ON k.constraint_schema = c.constraint_schema \
             AND k.constraint_name = c.constraint_name \
             AND k.table_schema = c.table_schema AND k.table_name = c.table_name \
             WHERE c.table_schema = {database} AND c.table_name = {name} \
             GROUP BY c.constraint_name, c.constraint_type \
             ORDER BY FIELD(c.constraint_type, 'PRIMARY KEY', 'UNIQUE', 'FOREIGN KEY'), \
             c.constraint_name"
        ),
        Folder::Constraints => format!(
            "SELECT c.constraint_name, CONCAT('check ', k.check_clause) \
             FROM information_schema.table_constraints c \
             JOIN information_schema.check_constraints k \
             ON k.constraint_schema = c.constraint_schema \
             AND k.constraint_name = c.constraint_name \
             WHERE c.constraint_type = 'CHECK' AND c.table_schema = {database} \
             AND c.table_name = {name} ORDER BY c.constraint_name"
        ),
        Folder::Triggers => format!(
            "SELECT trigger_name, LOWER(CONCAT(action_timing, ' ', event_manipulation)) \
             FROM information_schema.triggers WHERE event_object_schema = {database} \
             AND event_object_table = {name} ORDER BY trigger_name"
        ),
        // An index can have an expression in the place of a column.
        Folder::Indexes => format!(
            "SELECT index_name, CONCAT(IF(MAX(non_unique) = 0, 'unique ', ''), \
             LOWER(MAX(index_type)), ' (', GROUP_CONCAT(IFNULL(column_name, 'expression') \
             ORDER BY seq_in_index SEPARATOR ', '), ')') \
             FROM information_schema.statistics WHERE {is_owner} \
             GROUP BY index_name ORDER BY index_name = 'PRIMARY' DESC, index_name"
        ),
        // The first one of a function is what it returns.
        Folder::Parameters => format!(
            "SELECT IFNULL(parameter_name, 'Returns'), CONCAT(dtd_identifier, \
             CASE parameter_mode WHEN 'OUT' THEN ', output' WHEN 'INOUT' \
             THEN ', input and output' ELSE '' END) FROM information_schema.parameters \
             WHERE specific_schema = {database} AND specific_name = {name} \
             ORDER BY routine_type, ordinal_position"
        ),
        _ => return None,
    })
}

pub(super) fn design(database: &str, table: &Table) -> String {
    format!(
        "SELECT column_name, column_type, column_key = 'PRI', is_nullable = 'YES', \
         column_default, IF(IFNULL(generation_expression, '') <> '', \
         CONCAT('Computed: ', generation_expression), \
         TRIM(REPLACE(extra, 'DEFAULT_GENERATED', ''))) \
         FROM information_schema.columns WHERE table_schema = {} AND table_name = {} \
         ORDER BY ordinal_position",
        literal(database),
        literal(&table.name)
    )
}

/// What the server sends as text, whatever it calls the type.
pub(super) fn text(value: Value) -> Option<String> {
    match value {
        Value::Text(text) => Some(text),
        Value::Bytes(bytes) => String::from_utf8(bytes).ok(),
        _ => None,
    }
}

pub(super) fn name(row: Row) -> Result<String, DriverError> {
    let mut values = row.into_iter();
    values.next().and_then(text).ok_or_else(unexpected)
}

pub(super) fn table(row: Row) -> Result<Table, DriverError> {
    name(row).map(|name| Table { schema: None, name })
}

pub(super) fn row_count(row: Row) -> Result<TableRowCount, DriverError> {
    let [name, rows] = <[Value; 2]>::try_from(row).map_err(|_| unexpected())?;
    let rows = match rows {
        Value::Int(rows) => u64::try_from(rows).unwrap_or(0),
        _ => return Err(unexpected()),
    };
    Ok(TableRowCount {
        table: table(vec![name])?,
        rows: RowCount::Estimated(rows),
    })
}

pub(super) fn object(row: Row) -> Result<DbObject, DriverError> {
    let [name, detail] = <[Value; 2]>::try_from(row).map_err(|_| unexpected())?;
    Ok(DbObject {
        schema: None,
        name: text(name).ok_or_else(unexpected)?,
        detail: text(detail).unwrap_or_default(),
    })
}

pub(super) fn column_design(row: Row) -> Result<ColumnDesign, DriverError> {
    let [name, type_name, primary_key, nullable, default, detail] =
        <[Value; 6]>::try_from(row).map_err(|_| unexpected())?;
    Ok(ColumnDesign {
        name: text(name).ok_or_else(unexpected)?,
        type_name: text(type_name).ok_or_else(unexpected)?,
        primary_key: primary_key == Value::Int(1),
        nullable: nullable == Value::Int(1),
        default: text(default),
        detail: text(detail).unwrap_or_default(),
    })
}

pub(super) fn gone() -> DriverError {
    DriverError::new(
        ErrorKind::Server,
        "The table is not there any more, or this user may not see it.",
    )
}

pub(super) fn unexpected() -> DriverError {
    DriverError::new(
        ErrorKind::Internal,
        "MySQL described its objects in an unexpected form.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_text_cannot_break_out_of_the_query() {
        assert_eq!(identifier("a`; DROP TABLE b"), "`a``; DROP TABLE b`");
        assert_eq!(literal("it's"), "'it''s'");
        assert_eq!(literal("\\'"), "_utf8mb4 X'5C27'");
    }
}
