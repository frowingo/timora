//! Reads rows to edit them, and writes the changes.
//!
//! Values are written as text without a type. The server then reads them as the type
//! of the column, so it is the server that says what is wrong with one.

use timora_core::{
    Comparison, DriverError, EditColumn, EditableRows, ErrorKind, FieldChange, Filter, Row,
    RowChange, RowsRequest, Table, Value,
};
use tokio_postgres::types::Type;

use super::{
    catalog::{identifier, is_relation, literal, name, unexpected},
    link::TextRow,
    value::is_exact,
};

/// What has to be known about a column to read and write it.
#[derive(Debug)]
pub(super) struct Column {
    name: String,
    type_name: String,
    /// The type, or the one a domain is based on.
    type_id: u32,
    /// The server's own group for this type.
    category: String,
    nullable: bool,
    /// The server sets it: generated, or always an identity.
    is_set: bool,
    is_key: bool,
}

/// The key is the primary key, or else a unique index that allows no NULL.
pub(super) fn columns(table: &Table) -> String {
    format!(
        "SELECT a.attname, format_type(a.atttypid, a.atttypmod), \
         coalesce(nullif(t.typbasetype, 0), t.oid)::bigint, t.typcategory, \
         NOT (a.attnotnull OR t.typnotnull), a.attgenerated <> '' OR a.attidentity = 'a', \
         coalesce(a.attnum = ANY (key.columns), false) \
         FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace JOIN pg_type t ON t.oid = a.atttypid \
         LEFT JOIN LATERAL (SELECT k.columns FROM pg_index i CROSS JOIN LATERAL \
         (SELECT array_agg(i.indkey[x]) AS columns FROM generate_series(0, i.indnkeyatts - 1) x) k \
         WHERE i.indrelid = c.oid AND i.indisunique AND i.indisvalid AND i.indpred IS NULL \
         AND i.indexprs IS NULL AND NOT EXISTS (SELECT 1 FROM pg_attribute z \
         WHERE z.attrelid = c.oid AND z.attnum = ANY (k.columns) AND NOT z.attnotnull) \
         ORDER BY i.indisprimary DESC, i.indexrelid LIMIT 1) key ON true \
         WHERE {} AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum",
        is_relation(table)
    )
}

pub(super) fn column(row: TextRow) -> Result<Column, DriverError> {
    let row: Option<Vec<String>> = row.into_iter().collect();
    match row.map(<[String; 7]>::try_from) {
        Some(Ok([name, type_name, type_id, category, nullable, is_set, is_key])) => Ok(Column {
            name,
            type_name,
            type_id: type_id.parse().map_err(|_| unexpected())?,
            category,
            nullable: nullable == "t",
            is_set: is_set == "t",
            is_key: is_key == "t",
        }),
        _ => Err(unexpected()),
    }
}

impl Column {
    fn is_text(&self) -> bool {
        self.category == "S"
    }

    /// The column where it can be compared with a value. Some types have no `=`, or
    /// one that means something else.
    fn compared(&self) -> String {
        let name = identifier(&self.name);
        let has_no_equality = [Type::JSON, Type::XML]
            .iter()
            .any(|known| known.oid() == self.type_id);
        match has_no_equality || self.category == "G" {
            true => format!("{name}::text"),
            false => name,
        }
    }

    /// Text as a value of this column.
    fn value(&self, text: &str) -> String {
        // As Timora shows bytes. The server has another way to write them.
        let digits = text
            .strip_prefix("0x")
            .filter(|_| self.type_id == Type::BYTEA.oid());
        match digits {
            Some(digits) => literal(&format!("\\x{digits}")),
            None => literal(text),
        }
    }

    fn described(&self) -> EditColumn {
        EditColumn {
            name: self.name.clone(),
            type_name: self.type_name.clone(),
            is_key: self.is_key,
            is_text: self.is_text(),
            nullable: self.nullable,
            can_update: !self.is_set,
            can_insert: !self.is_set,
        }
    }
}

fn find<'a>(columns: &'a [Column], name: &str) -> Result<&'a Column, DriverError> {
    let mut found = columns.iter();
    found.find(|column| column.name == name).ok_or_else(|| {
        DriverError::new(
            ErrorKind::Server,
            format!("The table no longer has the column “{name}”."),
        )
    })
}

pub(super) fn read(request: &RowsRequest, columns: &[Column]) -> Result<String, DriverError> {
    let selected: Vec<_> = columns
        .iter()
        .map(|column| identifier(&column.name))
        .collect();
    let mut sql = format!(
        "SELECT {} FROM {}",
        selected.join(", "),
        name(&request.table)
    );
    match &request.filter {
        Some(filter) => {
            let column = find(columns, &filter.column)?;
            sql.push_str(&format!(" WHERE {}", condition(column, filter)));
        }
        // So that the same rows come again. With a filter it could mean sorting many.
        None => {
            let key = columns.iter().filter(|column| column.is_key);
            let key: Vec<_> = key.map(|column| identifier(&column.name)).collect();
            if !key.is_empty() {
                sql.push_str(&format!(" ORDER BY {}", key.join(", ")));
            }
        }
    }
    sql.push_str(&format!(" LIMIT {}", request.limit));
    Ok(sql)
}

fn condition(column: &Column, filter: &Filter) -> String {
    let sign = match filter.comparison {
        Comparison::Equal => "=",
        Comparison::NotEqual => "<>",
        Comparison::Less => "<",
        Comparison::LessOrEqual => "<=",
        Comparison::Greater => ">",
        Comparison::GreaterOrEqual => ">=",
        Comparison::Contains => {
            let (name, text) = (identifier(&column.name), literal(&filter.value));
            return format!("strpos({name}::text, {text}) > 0");
        }
        Comparison::IsNull => return format!("{} IS NULL", identifier(&column.name)),
        Comparison::IsNotNull => return format!("{} IS NOT NULL", identifier(&column.name)),
    };
    format!(
        "{} {sign} {}",
        column.compared(),
        column.value(&filter.value)
    )
}

pub(super) fn type_ids(columns: &[Column]) -> Vec<u32> {
    columns.iter().map(|column| column.type_id).collect()
}

pub(super) fn rows(columns: &[Column], rows: Vec<Row>) -> EditableRows {
    let read = |row: Row| row.into_iter().map(Some).collect();
    EditableRows {
        columns: columns.iter().map(Column::described).collect(),
        rows: rows.into_iter().map(read).collect(),
        read_only: (!columns.iter().any(|column| column.is_key)).then(|| {
            "This table has no primary key, so its rows cannot be told apart and changed. New \
             rows can be added."
                .into()
        }),
    }
}

/// The statement for one change, and whether it has to change exactly one row.
pub(super) fn change(
    table: &Table,
    columns: &[Column],
    change: &RowChange,
) -> Result<(String, bool), DriverError> {
    let name = name(table);
    match change {
        RowChange::Insert { fields } if fields.is_empty() => {
            Ok((format!("INSERT INTO {name} DEFAULT VALUES"), false))
        }
        RowChange::Insert { fields } => {
            let (mut names, mut values) = (Vec::new(), Vec::new());
            for field in fields {
                let column = writable(columns, field)?;
                names.push(identifier(&column.name));
                values.push(written(column, field)?);
            }
            let (names, values) = (names.join(", "), values.join(", "));
            Ok((
                format!("INSERT INTO {name} ({names}) VALUES ({values})"),
                false,
            ))
        }
        RowChange::Update { key, fields } => {
            if fields.is_empty() || !has_key(columns, key) {
                return Err(key_changed());
            }
            let (mut set, mut conditions) = (Vec::new(), Vec::new());
            for (name, value) in key {
                let column = find(columns, name)?;
                conditions.push(format!(
                    "{} = {}",
                    column.compared(),
                    literal(&text(value)?)
                ));
            }
            for field in fields {
                let column = writable(columns, field)?;
                let name = identifier(&column.name);
                set.push(format!("{name} = {}", written(column, field)?));
                match &field.before {
                    Some(Value::Null) => conditions.push(format!("{name} IS NULL")),
                    Some(before) => conditions.push(is_still(column, before)?),
                    None => {}
                }
            }
            let (set, conditions) = (set.join(", "), conditions.join(" AND "));
            Ok((format!("UPDATE {name} SET {set} WHERE {conditions}"), true))
        }
        RowChange::Delete { key, before } => {
            if !has_key(columns, key) {
                return Err(key_changed());
            }
            let mut conditions = Vec::new();
            for (name, value) in key {
                let compared = find(columns, name)?.compared();
                conditions.push(format!("{compared} = {}", literal(&text(value)?)));
            }
            for (name, value) in before {
                let column = find(columns, name)?;
                match value {
                    Value::Null => conditions.push(format!("{} IS NULL", identifier(name))),
                    Value::Cut { .. } => {}
                    _ => conditions.push(is_still(column, value)?),
                }
            }
            let conditions = conditions.join(" AND ");
            Ok((format!("DELETE FROM {name} WHERE {conditions}"), true))
        }
    }
}

/// Whether the column has the value that was read.
fn is_still(column: &Column, value: &Value) -> Result<String, DriverError> {
    let name = identifier(&column.name);
    // A cast to text can differ from what the server sent: it adds the `/32` of an address.
    let name = match is_exact(column.type_id) {
        true => name,
        false => format!("format('%s', {name})"),
    };
    Ok(format!("{name} = {}", literal(&text(value)?)))
}

/// Whether all columns of the key are there. Without one a statement would be about more
/// than one row.
fn has_key(columns: &[Column], key: &[(String, Value)]) -> bool {
    let mut needed = columns.iter().filter(|column| column.is_key);
    !key.is_empty() && needed.all(|column| key.iter().any(|(name, _)| *name == column.name))
}

fn key_changed() -> DriverError {
    DriverError::new(
        ErrorKind::Server,
        "The key of this table has changed. Load the rows again.",
    )
}

fn writable<'a>(columns: &'a [Column], field: &FieldChange) -> Result<&'a Column, DriverError> {
    let column = find(columns, &field.column)?;
    match column.is_set {
        false => Ok(column),
        true => Err(DriverError::new(
            ErrorKind::Server,
            format!("The column “{}” cannot be changed here.", column.name),
        )),
    }
}

fn written(column: &Column, field: &FieldChange) -> Result<String, DriverError> {
    match &field.after {
        None => Ok("NULL".into()),
        Some(text) if text.trim().is_empty() && !column.is_text() => Err(DriverError::new(
            ErrorKind::Server,
            format!("The column “{}” needs a value.", column.name),
        )),
        Some(text) => Ok(column.value(text)),
    }
}

/// A value that was read, as the server reads it back.
fn text(value: &Value) -> Result<String, DriverError> {
    Ok(match value {
        Value::Bool(value) => value.to_string(),
        Value::Int(value) => value.to_string(),
        Value::Float(value) => format!("{value:?}"),
        Value::Decimal(text) | Value::Text(text) | Value::DateTime(text) | Value::Id(text) => {
            text.clone()
        }
        Value::Bytes(bytes) => {
            let digits = bytes.iter().map(|byte| format!("{byte:02x}"));
            format!("\\x{}", digits.collect::<String>())
        }
        Value::Null | Value::Other { .. } | Value::Array(_) | Value::Document(_) => {
            return Err(unexpected());
        }
        // Whether it still is the same cannot be checked.
        Value::Cut { .. } => return Err(DriverError::too_long_to_change()),
    })
}
