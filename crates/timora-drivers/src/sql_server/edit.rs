//! Reads rows to edit them, and writes the changes.
//!
//! Values are written as text literals and converted by the server, so it is the
//! server that says what is wrong with one.

use timora_core::{
    Comparison, DriverError, EditColumn, EditableRows, ErrorKind, FieldChange, Filter, Row,
    RowChange, RowsRequest, Table, Value,
};

use super::{
    catalog::{identifier, literal, unexpected},
    objects::is_owner,
};

/// What has to be known about a column to read and write it.
#[derive(Debug)]
pub(super) struct Column {
    name: String,
    /// The type of the server that it is based on. `None` for one such as `geography`.
    base: Option<String>,
    max_length: i64,
    precision: i64,
    scale: i64,
    collation: Option<String>,
    nullable: bool,
    /// The server sets it: computed or identity.
    is_set: bool,
    is_key: bool,
}

/// The key is the primary key, or else a unique index that allows no NULL.
pub(super) fn columns(path: &str, table: &Table) -> String {
    format!(
        "SELECT c.name, b.name, CAST(c.max_length AS int), CAST(c.precision AS int), \
         CAST(c.scale AS int), c.collation_name, c.is_nullable, \
         CAST(CASE WHEN c.is_computed = 1 OR c.is_identity = 1 THEN 1 ELSE 0 END AS bit), \
         CAST(CASE WHEN EXISTS (SELECT 1 FROM {path}sys.index_columns x \
         WHERE x.object_id = c.object_id AND x.column_id = c.column_id AND x.key_ordinal > 0 \
         AND x.index_id = ( \
         SELECT TOP (1) i.index_id FROM {path}sys.indexes i WHERE i.object_id = c.object_id \
         AND i.is_unique = 1 AND i.is_disabled = 0 AND i.has_filter = 0 AND i.is_hypothetical = 0 \
         AND NOT EXISTS (SELECT 1 FROM {path}sys.index_columns y JOIN {path}sys.columns z \
         ON z.object_id = y.object_id AND z.column_id = y.column_id \
         WHERE y.object_id = i.object_id AND y.index_id = i.index_id AND y.key_ordinal > 0 \
         AND z.is_nullable = 1) \
         ORDER BY i.is_primary_key DESC, i.index_id)) THEN 1 ELSE 0 END AS bit) \
         FROM {path}sys.columns c JOIN {path}sys.objects o ON o.object_id = c.object_id \
         JOIN {path}sys.schemas s ON s.schema_id = o.schema_id \
         LEFT JOIN {path}sys.types b ON b.user_type_id = c.system_type_id \
         WHERE {} ORDER BY c.column_id",
        is_owner(table)
    )
}

pub(super) fn column(row: Row) -> Result<Column, DriverError> {
    let text = |value| match value {
        Value::Text(text) => Some(text),
        _ => None,
    };
    match <[Value; 9]>::try_from(row) {
        Ok(
            [
                Value::Text(name),
                base,
                Value::Int(max_length),
                Value::Int(precision),
                Value::Int(scale),
                collation,
                Value::Bool(nullable),
                Value::Bool(is_set),
                Value::Bool(is_key),
            ],
        ) => Ok(Column {
            name,
            base: text(base),
            max_length,
            precision,
            scale,
            collation: text(collation),
            nullable,
            is_set,
            is_key,
        }),
        _ => Err(unexpected()),
    }
}

impl Column {
    fn base(&self) -> &str {
        self.base.as_deref().unwrap_or_default()
    }

    fn is_text(&self) -> bool {
        matches!(
            self.base(),
            "char" | "varchar" | "nchar" | "nvarchar" | "text" | "ntext" | "xml"
        )
    }

    /// Whether Timora can write text into it.
    fn is_writable(&self) -> bool {
        !self.is_set
            && !matches!(
                self.base(),
                "" | "timestamp"
                    | "image"
                    | "sql_variant"
                    | "geography"
                    | "geometry"
                    | "hierarchyid"
                    | "vector"
            )
    }

    fn identifies(&self) -> bool {
        !matches!(
            self.base(),
            "" | "sql_variant" | "geography" | "geometry" | "hierarchyid" | "vector"
        )
    }

    /// Its type as the server writes it.
    fn declaration(&self) -> String {
        let base = self.base();
        match base {
            "decimal" | "numeric" => format!("{base}({}, {})", self.precision, self.scale),
            "datetime2" | "datetimeoffset" | "time" => format!("{base}({})", self.scale),
            "binary" | "varbinary" | "timestamp" => "varbinary(max)".into(),
            _ => base.to_owned(),
        }
    }

    /// The column in a query. Some types have to be sent as text.
    fn selected(&self) -> String {
        let name = identifier(&self.name);
        match self.base() {
            "geography" | "geometry" | "" | "vector" => format!("CONVERT(nvarchar(max), {name})"),
            "sql_variant" | "hierarchyid" => format!("CONVERT(nvarchar(4000), {name})"),
            _ => name,
        }
    }

    /// The column where it can be compared.
    fn compared(&self) -> String {
        match self.base() {
            "text" | "ntext" | "xml" => {
                format!("CONVERT(nvarchar(max), {})", identifier(&self.name))
            }
            _ => self.selected(),
        }
    }

    /// Text as a value to write. Text columns take it as it is: a conversion would cut
    /// what is too long without saying so.
    fn value(&self, text: &str) -> String {
        match self.base() {
            "xml" => format!("CONVERT(xml, {}, 1)", literal(text)),
            _ if self.is_text() => literal(text),
            _ => self.converted(text),
        }
    }

    /// Text as a value to compare with.
    fn comparand(&self, text: &str) -> String {
        match (self.base(), &self.collation) {
            // Comparing with Unicode text would not use an index.
            ("char" | "varchar", Some(collation)) => {
                let length = if self.max_length < 0 { "max" } else { "8000" };
                let text = literal(text);
                format!("CONVERT(varchar({length}), {text} COLLATE {collation})")
            }
            ("" | "sql_variant" | "hierarchyid" | "geography" | "geometry" | "vector", _) => {
                literal(text)
            }
            _ if self.is_text() => literal(text),
            _ => self.converted(text),
        }
    }

    fn converted(&self, text: &str) -> String {
        // The order of day and month must not depend on the language of the user, and
        // bytes are written as 0x00FF.
        let style = match self.base() {
            "date" | "time" | "datetime" | "smalldatetime" | "datetime2" | "datetimeoffset" => {
                ", 121"
            }
            "binary" | "varbinary" | "timestamp" => ", 1",
            _ => "",
        };
        format!("CONVERT({}, {}{style})", self.declaration(), literal(text))
    }

    /// Whether the text of a value leads to exactly the same value again.
    fn is_exact(&self) -> bool {
        self.identifies() && !matches!(self.base(), "float" | "real" | "image" | "xml")
    }

    fn described(&self) -> EditColumn {
        EditColumn {
            name: self.name.clone(),
            type_name: self.base.clone().unwrap_or_else(|| "unknown".into()),
            is_key: self.is_key,
            is_text: self.is_text(),
            nullable: self.nullable,
            can_update: self.is_writable(),
            can_insert: self.is_writable(),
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

pub(super) fn name(path: &str, table: &Table) -> String {
    let schema = table.schema.as_deref().unwrap_or("dbo");
    format!("{path}{}.{}", identifier(schema), identifier(&table.name))
}

pub(super) fn read(
    path: &str,
    request: &RowsRequest,
    columns: &[Column],
) -> Result<String, DriverError> {
    let selected: Vec<_> = columns.iter().map(Column::selected).collect();
    let mut sql = format!(
        "SELECT TOP ({}) {} FROM {}",
        request.limit,
        selected.join(", "),
        name(path, &request.table)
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
            let text = match column.is_text() {
                true => column.compared(),
                false => format!("CONVERT(nvarchar(4000), {})", column.compared()),
            };
            return format!("CHARINDEX({}, {text}) > 0", literal(&filter.value));
        }
        Comparison::IsNull => return format!("{} IS NULL", identifier(&column.name)),
        Comparison::IsNotNull => return format!("{} IS NOT NULL", identifier(&column.name)),
    };
    let value = column.comparand(&filter.value);
    format!("{} {sign} {value}", column.compared())
}

pub(super) fn rows(columns: &[Column], rows: Vec<Row>) -> EditableRows {
    let has_key = columns.iter().any(|column| column.is_key)
        && columns
            .iter()
            .all(|column| !column.is_key || column.identifies());
    EditableRows {
        columns: columns.iter().map(Column::described).collect(),
        rows: rows
            .into_iter()
            .map(|row| row.into_iter().map(Some).collect())
            .collect(),
        read_only: (!has_key).then(|| {
            "This table has no primary key, so its rows cannot be told apart and changed. New \
             rows can be added."
                .into()
        }),
    }
}

/// The statement for one change. It fails unless exactly one row changes.
pub(super) fn change(
    path: &str,
    table: &Table,
    columns: &[Column],
    change: &RowChange,
) -> Result<String, DriverError> {
    let name = name(path, table);
    match change {
        RowChange::Insert { fields } if fields.is_empty() => {
            Ok(format!("INSERT INTO {name} DEFAULT VALUES"))
        }
        RowChange::Insert { fields } => {
            let (mut names, mut values) = (Vec::new(), Vec::new());
            for field in fields {
                let column = writable(columns, field)?;
                names.push(identifier(&column.name));
                values.push(written(column, field)?);
            }
            let (names, values) = (names.join(", "), values.join(", "));
            Ok(format!("INSERT INTO {name} ({names}) VALUES ({values})"))
        }
        RowChange::Update { key, fields } => {
            if fields.is_empty() || !has_key(columns, key) {
                return Err(key_changed());
            }
            let (mut set, mut conditions) = (Vec::new(), Vec::new());
            for (name, value) in key {
                let column = find(columns, name)?;
                conditions.push(is_still(column, value)?);
            }
            for field in fields {
                let column = writable(columns, field)?;
                let value = written(column, field)?;
                set.push(format!("{} = {value}", identifier(&column.name)));
                match &field.before {
                    Some(Value::Null) => {
                        conditions.push(format!("{} IS NULL", identifier(&column.name)));
                    }
                    Some(before) if column.is_exact() => {
                        conditions.push(is_still(column, before)?);
                    }
                    _ => {}
                }
            }
            let (set, conditions) = (set.join(", "), conditions.join(" AND "));
            Ok(format!(
                "UPDATE {name} SET {set} WHERE {conditions}; IF @@ROWCOUNT <> 1 \
                 RAISERROR(N'Somebody else changed or deleted this row. Load the rows again to \
                 see it.', 16, 1)"
            ))
        }
        RowChange::Delete { key, before } => {
            if !has_key(columns, key) {
                return Err(key_changed());
            }
            let mut conditions = Vec::new();
            for (name, value) in key {
                conditions.push(is_still(find(columns, name)?, value)?);
            }
            for (name, value) in before {
                let column = find(columns, name)?;
                match value {
                    Value::Null => conditions.push(format!("{} IS NULL", identifier(name))),
                    Value::Cut { .. } => {}
                    _ if column.is_exact() => conditions.push(is_still(column, value)?),
                    _ => {}
                }
            }
            Ok(format!(
                "DELETE FROM {name} WHERE {}; IF @@ROWCOUNT <> 1 \
                 RAISERROR(N'Somebody else changed or deleted this row. Load the rows again to \
                 see it.', 16, 1)",
                conditions.join(" AND ")
            ))
        }
    }
}

fn is_still(column: &Column, value: &Value) -> Result<String, DriverError> {
    let text = text(value)?;
    let compared = column.compared();
    Ok(format!("{compared} = {}", column.comparand(&text)))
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
    match column.is_writable() {
        true => Ok(column),
        false => Err(DriverError::new(
            ErrorKind::Server,
            format!("The column “{}” cannot be changed here.", column.name),
        )),
    }
}

fn written(column: &Column, field: &FieldChange) -> Result<String, DriverError> {
    match &field.after {
        None => Ok("NULL".into()),
        // The server would take it for 0 or for the year 1900.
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
        Value::Bool(value) => u8::from(*value).to_string(),
        Value::Int(value) => value.to_string(),
        Value::Float(value) => format!("{value:?}"),
        Value::Decimal(text) | Value::Text(text) | Value::DateTime(text) | Value::Id(text) => {
            text.clone()
        }
        Value::Bytes(bytes) => {
            let digits = bytes.iter().map(|byte| format!("{byte:02X}"));
            format!("0x{}", digits.collect::<String>())
        }
        Value::Null | Value::Other { .. } | Value::Array(_) | Value::Document(_) => {
            return Err(unexpected());
        }
        // Whether it still is the same cannot be checked.
        Value::Cut { .. } => {
            return Err(DriverError::too_long_to_change());
        }
    })
}
