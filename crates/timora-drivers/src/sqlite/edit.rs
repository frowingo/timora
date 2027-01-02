//! Reads rows to edit them, and writes the changes.
//!
//! SQLite takes any value in almost any column: what is no number becomes text in a
//! column for numbers. So here it is the driver that refuses a value that cannot be meant.

use rusqlite::{Connection, TransactionBehavior, params_from_iter, types::Value as Stored};
use timora_core::{
    Comparison, DEFAULT_SIZE_LIMIT, DriverError, EDIT_VALUE_LIMIT, EditColumn, EditableRows,
    ErrorKind, FieldChange, Filter, RowChange, RowChanges, RowsRequest, Value,
};
use tokio_util::sync::CancellationToken;

use super::{
    catalog::{self, fetch, identifier},
    failed, script,
};

/// The columns of the first unique index that allows no NULL and has every row.
const UNIQUE: &str = "SELECT i.name FROM pragma_index_info(( \
     SELECT l.name FROM pragma_index_list(?1, 'main') l WHERE l.\"unique\" AND NOT l.partial \
     AND NOT EXISTS (SELECT 1 FROM pragma_index_info(l.name, 'main') x \
     LEFT JOIN pragma_table_xinfo(?1, 'main') c ON c.cid = x.cid \
     WHERE c.\"notnull\" IS NOT 1) ORDER BY l.seq LIMIT 1), 'main') i";

/// What a column makes of a value. See <https://www.sqlite.org/datatype3.html>.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Affinity {
    Integer,
    Real,
    Text,
    /// Keeps everything as it is.
    Blob,
    /// Numbers where possible. Dates have it too.
    Numeric,
}

struct Column {
    name: String,
    type_name: String,
    affinity: Affinity,
    nullable: bool,
    is_generated: bool,
    is_key: bool,
}

fn affinity(type_name: &str) -> Affinity {
    let name = type_name.to_ascii_uppercase();
    let has = |parts: &[&str]| parts.iter().any(|part| name.contains(part));
    // The order matters.
    match () {
        () if has(&["INT"]) => Affinity::Integer,
        () if has(&["CHAR", "CLOB", "TEXT"]) => Affinity::Text,
        () if has(&["BLOB"]) || name.is_empty() => Affinity::Blob,
        () if has(&["REAL", "FLOA", "DOUB"]) => Affinity::Real,
        () => Affinity::Numeric,
    }
}

fn columns(connection: &Connection, table: &str) -> Result<Vec<Column>, DriverError> {
    let found = catalog::columns(connection, table)?;
    let key: Vec<String> = match found.iter().any(|column| column.in_primary_key) {
        true => {
            let key = found.iter().filter(|column| column.in_primary_key);
            key.map(|column| column.name.clone()).collect()
        }
        false => fetch(connection, UNIQUE, [table], |row| row.get(0))?,
    };
    let columns = found.into_iter().map(|column| Column {
        affinity: affinity(&column.type_name),
        is_key: key.contains(&column.name),
        name: column.name,
        type_name: column.type_name,
        nullable: column.nullable,
        is_generated: column.is_generated,
    });
    Ok(columns.collect())
}

impl Column {
    /// Declared for numbers only, in the words of the user.
    fn holds_numbers(&self) -> bool {
        let name = self.type_name.to_ascii_uppercase();
        matches!(self.affinity, Affinity::Integer | Affinity::Real)
            || self.affinity == Affinity::Numeric
                && ["NUM", "DEC", "BOOL"]
                    .iter()
                    .any(|part| name.contains(part))
    }

    fn is_boolean(&self) -> bool {
        self.type_name.to_ascii_uppercase().contains("BOOL")
    }

    /// Any text is a value, also an empty one.
    fn is_text(&self) -> bool {
        self.affinity == Affinity::Text || self.type_name.is_empty()
    }

    /// What was typed as a value. A value that was there before says which kind it is, if
    /// the column does not.
    fn value(&self, text: &str, before: Option<&Value>) -> Result<Stored, DriverError> {
        let kept = || Ok(Stored::Text(text.to_owned()));
        let refuse = |what: &str| {
            let text = format!("The column “{}” needs {what}.", self.name);
            Err(DriverError::new(ErrorKind::Server, text))
        };
        if text.trim().is_empty() && !self.is_text() {
            return refuse("a value");
        }
        let was_text = matches!(before, Some(Value::Text(_)));
        let was_bytes = matches!(before, Some(Value::Bytes(_)));
        if was_bytes || self.affinity == Affinity::Blob && !self.is_text() && !was_text {
            return match bytes(text) {
                Some(bytes) => Ok(Stored::Blob(bytes)),
                None => refuse("bytes, written as 0x00FF"),
            };
        }
        if self.holds_numbers() && !was_text {
            if self.is_boolean() {
                match text.trim().to_ascii_lowercase().as_str() {
                    "true" => return Ok(Stored::Integer(1)),
                    "false" => return Ok(Stored::Integer(0)),
                    _ => {}
                }
            }
            return match number(text) {
                // It would become a number that is only close to it.
                Some(Stored::Real(_)) if self.affinity == Affinity::Integer && is_whole(text) => {
                    refuse("a number of at most 64 bits")
                }
                Some(number) => Ok(number),
                None => refuse("a number"),
            };
        }
        // Nothing else says that it is a number.
        if self.affinity == Affinity::Blob
            && matches!(before, Some(Value::Int(_) | Value::Float(_)))
            && let Some(number) = number(text)
        {
            return Ok(number);
        }
        kept()
    }

    fn described(&self) -> EditColumn {
        EditColumn {
            name: self.name.clone(),
            type_name: self.type_name.clone(),
            is_key: self.is_key,
            is_text: self.is_text(),
            nullable: self.nullable,
            can_update: !self.is_generated,
            can_insert: !self.is_generated,
        }
    }
}

fn is_whole(text: &str) -> bool {
    let digits = text.trim().trim_start_matches(['+', '-']);
    digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn number(text: &str) -> Option<Stored> {
    let text = text.trim();
    if let Ok(whole) = text.parse() {
        return Some(Stored::Integer(whole));
    }
    // Rust also knows `inf` and `nan`.
    let is_plain = |c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E');
    let number: f64 = text.parse().ok().filter(|_| text.chars().all(is_plain))?;
    number.is_finite().then_some(Stored::Real(number))
}

fn bytes(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    let digits = text.strip_prefix("0x").or(text.strip_prefix("0X"))?;
    let (pairs, []) = digits.as_bytes().as_chunks::<2>() else {
        return None;
    };
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let pairs = pairs
        .iter()
        .map(|[high, low]| u8::try_from(digit(*high)? * 16 + digit(*low)?).ok());
    pairs.collect()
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

pub(super) fn read(
    connection: &Connection,
    request: &RowsRequest,
) -> Result<EditableRows, DriverError> {
    let table = &request.table.name;
    let columns = columns(connection, table)?;
    let names: Vec<_> = columns
        .iter()
        .map(|column| identifier(&column.name))
        .collect();
    let mut sql = format!(
        "SELECT {} FROM main.{}",
        names.join(", "),
        identifier(table)
    );
    let mut value = None;
    match &request.filter {
        Some(filter) => {
            let column = find(&columns, &filter.column)?;
            sql.push_str(&format!(" WHERE {}", condition(column, filter.comparison)));
            value = comparand(column, filter)?;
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
    let mut statement = connection.prepare(&sql).map_err(failed)?;
    let mut found = statement.query(params_from_iter(value)).map_err(failed)?;
    let (mut rows, mut size) = (Vec::new(), 0);
    while let Some(row) = found.next().map_err(failed)? {
        let values = (0..columns.len()).map(|index| {
            let stored = row.get_ref(index)?;
            Ok(script::value(stored, EDIT_VALUE_LIMIT))
        });
        let values: Vec<_> = values.collect::<Result<_, _>>().map_err(failed)?;
        size += values.iter().map(Value::size).sum::<usize>();
        if size > DEFAULT_SIZE_LIMIT {
            return Err(DriverError::too_large_to_edit());
        }
        rows.push(values.into_iter().map(Some).collect());
    }
    let has_key = columns.iter().any(|column| column.is_key);
    Ok(EditableRows {
        columns: columns.iter().map(Column::described).collect(),
        rows,
        read_only: (!has_key).then(|| {
            "This table has no primary key, so its rows cannot be told apart and changed. New \
             rows can be added."
                .into()
        }),
    })
}

fn condition(column: &Column, comparison: Comparison) -> String {
    let name = identifier(&column.name);
    match comparison {
        Comparison::Equal => format!("{name} = ?1"),
        Comparison::NotEqual => format!("{name} <> ?1"),
        Comparison::Less => format!("{name} < ?1"),
        Comparison::LessOrEqual => format!("{name} <= ?1"),
        Comparison::Greater => format!("{name} > ?1"),
        Comparison::GreaterOrEqual => format!("{name} >= ?1"),
        Comparison::Contains => format!("instr(CAST({name} AS TEXT), ?1) > 0"),
        Comparison::IsNull => format!("{name} IS NULL"),
        Comparison::IsNotNull => format!("{name} IS NOT NULL"),
    }
}

fn comparand(column: &Column, filter: &Filter) -> Result<Option<Stored>, DriverError> {
    let text = &filter.value;
    Ok(match filter.comparison {
        comparison if !comparison.needs_value() => None,
        Comparison::Contains => Some(Stored::Text(text.clone())),
        // Such a column has values of any kind, and the text looks like one of them.
        _ if column.affinity == Affinity::Blob => Some(
            bytes(text)
                .map(Stored::Blob)
                .or_else(|| number(text))
                .unwrap_or_else(|| Stored::Text(text.clone())),
        ),
        _ => Some(column.value(text, None)?),
    })
}

/// Writes all changes or none, and returns how many there were.
pub(super) fn save(
    connection: &mut Connection,
    changes: &RowChanges,
    cancel: &CancellationToken,
) -> Result<usize, DriverError> {
    // Dropping it undoes everything.
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(failed)?;
    let table = &changes.table.name;
    let columns = columns(&transaction, table)?;
    for change in &changes.changes {
        if cancel.is_cancelled() {
            return Err(DriverError::cancelled());
        }
        let (sql, values) = statement(table, &columns, change)?;
        let changed = transaction
            .execute(&sql, params_from_iter(values))
            .map_err(failed)?;
        if changed != 1 {
            return Err(DriverError::new(
                ErrorKind::Server,
                "Somebody else changed or deleted this row. Load the rows again to see it.",
            ));
        }
    }
    transaction.commit().map_err(failed)?;
    Ok(changes.changes.len())
}

fn statement(
    table: &str,
    columns: &[Column],
    change: &RowChange,
) -> Result<(String, Vec<Stored>), DriverError> {
    let table = format!("main.{}", identifier(table));
    let mut values = Vec::new();
    match change {
        RowChange::Insert { fields } if fields.is_empty() => {
            Ok((format!("INSERT INTO {table} DEFAULT VALUES"), values))
        }
        RowChange::Insert { fields } => {
            let mut names = Vec::new();
            for field in fields {
                names.push(identifier(&writable(columns, field)?.name));
                values.push(written(columns, field)?);
            }
            let places = vec!["?"; names.len()].join(", ");
            let names = names.join(", ");
            Ok((
                format!("INSERT INTO {table} ({names}) VALUES ({places})"),
                values,
            ))
        }
        RowChange::Update { key, fields } => {
            if fields.is_empty() || !has_key(columns, key) {
                return Err(key_changed());
            }
            let (mut set, mut conditions) = (Vec::new(), Vec::new());
            for field in fields {
                set.push(format!(
                    "{} = ?",
                    identifier(&writable(columns, field)?.name)
                ));
                values.push(written(columns, field)?);
            }
            let key = key.iter().map(|(name, value)| (name, value));
            let before = fields
                .iter()
                .filter_map(|field| Some((&field.column, field.before.as_ref()?)));
            for (name, value) in key.chain(before) {
                let name = identifier(&find(columns, name)?.name);
                // `IS` also finds NULL. The order of the column could ignore the case.
                conditions.push(format!("{name} COLLATE BINARY IS ?"));
                values.push(stored(value)?);
            }
            let (set, conditions) = (set.join(", "), conditions.join(" AND "));
            Ok((
                format!("UPDATE {table} SET {set} WHERE {conditions}"),
                values,
            ))
        }
        RowChange::Delete { key, before } => {
            if !has_key(columns, key) {
                return Err(key_changed());
            }
            let before = before.iter();
            let before = before.filter(|(_, value)| !matches!(value, Value::Cut { .. }));
            let mut conditions = Vec::new();
            for (name, value) in key.iter().chain(before) {
                let name = identifier(&find(columns, name)?.name);
                conditions.push(format!("{name} COLLATE BINARY IS ?"));
                values.push(stored(value)?);
            }
            let conditions = conditions.join(" AND ");
            Ok((format!("DELETE FROM {table} WHERE {conditions}"), values))
        }
    }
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
    match column.is_generated {
        false => Ok(column),
        true => Err(DriverError::new(
            ErrorKind::Server,
            format!("The column “{}” cannot be changed here.", column.name),
        )),
    }
}

fn written(columns: &[Column], field: &FieldChange) -> Result<Stored, DriverError> {
    match &field.after {
        None => Ok(Stored::Null),
        Some(text) => writable(columns, field)?.value(text, field.before.as_ref()),
    }
}

/// A value that was read, as it is in the file.
fn stored(value: &Value) -> Result<Stored, DriverError> {
    Ok(match value {
        Value::Null => Stored::Null,
        Value::Int(value) => Stored::Integer(*value),
        Value::Float(value) => Stored::Real(*value),
        Value::Text(text) => Stored::Text(text.clone()),
        Value::Bytes(bytes) => Stored::Blob(bytes.clone()),
        // Whether it still is the same cannot be checked.
        Value::Cut { .. } => return Err(DriverError::too_long_to_change()),
        _ => {
            return Err(DriverError::new(
                ErrorKind::Internal,
                "The row has a value that SQLite cannot have.",
            ));
        }
    })
}
