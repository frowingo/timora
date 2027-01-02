//! Reads rows to edit them, and writes the changes.

use timora_core::{
    Comparison, DriverError, EditColumn, EditableRows, ErrorKind, FieldChange, Filter, Row,
    RowChange, RowsRequest, Table, Value,
};

use super::catalog::{bytes, identifier, literal, path, text, unexpected};

/// What has to be known about a column to read and write it.
#[derive(Debug)]
pub(super) struct Column {
    name: String,
    /// The type without its length, such as `varchar`.
    base: String,
    /// The whole type, such as `bit(1)`.
    declaration: String,
    nullable: bool,
    /// The server computes it.
    is_generated: bool,
    is_key: bool,
}

/// The key is the primary key, or else a unique index that allows no NULL.
pub(super) fn columns(database: &str, table: &Table) -> String {
    let (database, table) = (literal(database), literal(&table.name));
    format!(
        "SELECT c.column_name, LOWER(c.data_type), LOWER(c.column_type), c.is_nullable = 'YES', \
         IFNULL(c.generation_expression, '') <> '', k.column_name IS NOT NULL \
         FROM information_schema.columns c LEFT JOIN ( \
         SELECT s.column_name FROM information_schema.statistics s JOIN ( \
         SELECT index_name FROM information_schema.statistics \
         WHERE table_schema = {database} AND table_name = {table} AND non_unique = 0 \
         GROUP BY index_name HAVING COUNT(column_name) = COUNT(*) AND SUM(nullable = 'YES') = 0 \
         ORDER BY index_name = 'PRIMARY' DESC, index_name LIMIT 1) i \
         ON i.index_name = s.index_name \
         WHERE s.table_schema = {database} AND s.table_name = {table} \
         ) k ON k.column_name = c.column_name \
         WHERE c.table_schema = {database} AND c.table_name = {table} ORDER BY c.ordinal_position"
    )
}

pub(super) fn column(row: Row) -> Result<Column, DriverError> {
    let [name, base, declaration, nullable, is_generated, is_key] =
        <[Value; 6]>::try_from(row).map_err(|_| unexpected())?;
    let needed = |value| text(value).ok_or_else(unexpected);
    Ok(Column {
        name: needed(name)?,
        base: needed(base)?,
        declaration: needed(declaration)?,
        nullable: nullable == Value::Int(1),
        is_generated: is_generated == Value::Int(1),
        is_key: is_key == Value::Int(1),
    })
}

/// Whether changes to the table can be undone.
pub(super) fn is_transactional(database: &str, table: &Table) -> String {
    format!(
        "SELECT IFNULL(e.transactions, '') = 'YES' FROM information_schema.tables t \
         LEFT JOIN information_schema.engines e ON e.engine = t.engine \
         WHERE t.table_schema = {} AND t.table_name = {}",
        literal(database),
        literal(&table.name)
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Text,
    /// Has a fixed list of values.
    Choice,
    Json,
    Integer,
    Decimal,
    /// Its text does not lead to the same value again.
    Float,
    Double,
    Bit,
    Bytes,
    Time,
    /// Such as `geometry`, which Timora only shows.
    Other,
}

impl Column {
    fn kind(&self) -> Kind {
        match self.base.as_str() {
            "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" => Kind::Text,
            "enum" | "set" => Kind::Choice,
            "json" => Kind::Json,
            "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "year" => Kind::Integer,
            "decimal" => Kind::Decimal,
            "float" => Kind::Float,
            "double" => Kind::Double,
            "bit" => Kind::Bit,
            "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" => Kind::Bytes,
            "date" | "datetime" | "timestamp" | "time" => Kind::Time,
            _ => Kind::Other,
        }
    }

    fn is_text(&self) -> bool {
        matches!(self.kind(), Kind::Text | Kind::Choice)
    }

    fn is_writable(&self) -> bool {
        !self.is_generated && self.kind() != Kind::Other
    }

    /// Its value finds the row again.
    fn identifies(&self) -> bool {
        !matches!(self.kind(), Kind::Float | Kind::Other)
    }

    /// Text from the user as a value of the column. Numbers and bytes are checked here, because
    /// the server would compare `two` as 0 and store the text `1` as the bits of that character.
    fn value(&self, text: &str) -> Result<String, DriverError> {
        let number = text.trim();
        let wrong = |what: &str| {
            DriverError::new(
                ErrorKind::Server,
                format!("The column “{}” needs {what}.", self.name),
            )
        };
        if number.is_empty() && !self.is_text() {
            // The server would take it for 0.
            return Err(wrong("a value"));
        }
        match self.kind() {
            Kind::Integer => match number.parse::<i128>() {
                Ok(number) => Ok(number.to_string()),
                Err(_) => Err(wrong("a whole number")),
            },
            Kind::Decimal => match is_decimal(number) {
                true => Ok(number.to_owned()),
                false => Err(wrong("a number, such as 12.5")),
            },
            Kind::Float | Kind::Double => match number.parse::<f64>() {
                // With an exponent it is not taken for a decimal number.
                Ok(number) if number.is_finite() => Ok(format!("{number:e}")),
                _ => Err(wrong("a number, such as 12.5")),
            },
            Kind::Bit => match number.to_ascii_lowercase().as_str() {
                "true" => Ok("1".into()),
                "false" => Ok("0".into()),
                number => match number.parse::<u64>() {
                    Ok(number) => Ok(number.to_string()),
                    Err(_) => Err(wrong("a whole number")),
                },
            },
            Kind::Bytes => {
                let digits = number
                    .strip_prefix("0x")
                    .or_else(|| number.strip_prefix("0X"));
                let digits = digits.filter(|digits| {
                    digits.len().is_multiple_of(2) && digits.bytes().all(|b| b.is_ascii_hexdigit())
                });
                match digits {
                    Some(digits) => Ok(format!("X'{digits}'")),
                    None => Err(wrong("bytes, such as 0x00FF")),
                }
            }
            Kind::Text | Kind::Choice | Kind::Json | Kind::Time | Kind::Other => Ok(literal(text)),
        }
    }

    /// The column as text, to compare every character. Its own rules could take `a` for `A`.
    fn exact_text(&self) -> String {
        format!(
            "CONVERT({} USING utf8mb4) COLLATE utf8mb4_bin",
            identifier(&self.name)
        )
    }

    fn condition(&self, filter: &Filter) -> Result<String, DriverError> {
        let name = identifier(&self.name);
        let sign = match filter.comparison {
            Comparison::Equal => "=",
            Comparison::NotEqual => "<>",
            Comparison::Less => "<",
            Comparison::LessOrEqual => "<=",
            Comparison::Greater => ">",
            Comparison::GreaterOrEqual => ">=",
            Comparison::Contains => {
                let text = match self.kind() {
                    Kind::Text | Kind::Choice => name,
                    Kind::Bytes => format!("CONCAT('0x', HEX({name}))"),
                    Kind::Bit => format!("CAST({name} + 0 AS CHAR)"),
                    _ => format!("CAST({name} AS CHAR)"),
                };
                return Ok(format!("LOCATE({}, {text}) > 0", literal(&filter.value)));
            }
            Comparison::IsNull => return Ok(format!("{name} IS NULL")),
            Comparison::IsNotNull => return Ok(format!("{name} IS NOT NULL")),
        };
        let value = self.value(&filter.value)?;
        Ok(match self.kind() {
            Kind::Json => format!("{name} {sign} CAST({value} AS JSON)"),
            Kind::Float => format!("{name} {sign} CAST({value} AS FLOAT)"),
            _ => format!("{name} {sign} {value}"),
        })
    }

    /// Whether the value is still the one that was read. `None` if that cannot be told.
    fn is_still(&self, value: &Value, is_key: bool) -> Result<Option<String>, DriverError> {
        let name = identifier(&self.name);
        let value = match value {
            Value::Null => return Ok(Some(format!("{name} IS NULL"))),
            _ if !self.identifies() => return Ok(None),
            // Whether it still is the same cannot be checked.
            Value::Cut { .. } => return Err(DriverError::too_long_to_change()),
            Value::Bool(value) => u8::from(*value).to_string(),
            Value::Int(value) => value.to_string(),
            Value::Float(value) => format!("{value:e}"),
            Value::Decimal(text) if is_decimal(text) => text.clone(),
            Value::Bytes(value) => bytes(value),
            // Only this way it can use the index.
            Value::Text(text) if !is_key => {
                return Ok(Some(format!("{} = {}", self.exact_text(), literal(text))));
            }
            Value::Text(text) | Value::DateTime(text) => literal(text),
            _ => return Err(unexpected()),
        };
        Ok(Some(format!("{name} = {value}")))
    }

    fn described(&self) -> EditColumn {
        EditColumn {
            name: self.name.clone(),
            type_name: self.declaration.clone(),
            is_key: self.is_key,
            is_text: self.is_text(),
            nullable: self.nullable,
            can_update: self.is_writable(),
            can_insert: self.is_writable(),
        }
    }
}

/// Digits with at most one point, and a sign.
fn is_decimal(text: &str) -> bool {
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    digits.bytes().any(|byte| byte.is_ascii_digit())
        && digits
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
        && digits.bytes().filter(|byte| *byte == b'.').count() <= 1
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
    let selected = columns.iter().map(|column| {
        let name = identifier(&column.name);
        match column.base.as_str() {
            "geometry" | "point" | "linestring" | "polygon" | "multipoint" | "multilinestring"
            | "multipolygon" | "geomcollection" | "geometrycollection" => {
                format!("ST_AsText({name})")
            }
            _ => name,
        }
    });
    let selected = selected.collect::<Vec<_>>().join(", ");
    let from = path(&request.database, &request.table);
    let mut sql = format!("SELECT {selected} FROM {from}");
    match &request.filter {
        Some(filter) => {
            let column = find(columns, &filter.column)?;
            sql.push_str(&format!(" WHERE {}", column.condition(filter)?));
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

pub(super) fn rows(columns: &[Column], rows: Vec<Row>) -> EditableRows {
    let mut key = columns.iter().filter(|column| column.is_key).peekable();
    let has_key = key.peek().is_some() && key.all(Column::identifies);
    let rows = rows.into_iter();
    EditableRows {
        columns: columns.iter().map(Column::described).collect(),
        rows: rows
            .map(|row| row.into_iter().map(Some).collect())
            .collect(),
        read_only: (!has_key).then(|| {
            "This table has no primary key, so its rows cannot be told apart and changed. New \
             rows can be added."
                .into()
        }),
    }
}

/// The statement for one change.
pub(super) fn change(
    database: &str,
    table: &Table,
    columns: &[Column],
    change: &RowChange,
) -> Result<String, DriverError> {
    let name = path(database, table);
    match change {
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
                let is_still = find(columns, name)?.is_still(value, true)?;
                conditions.push(is_still.ok_or_else(key_changed)?);
            }
            for field in fields {
                let column = writable(columns, field)?;
                let value = written(column, field)?;
                set.push(format!("{} = {value}", identifier(&column.name)));
                if let Some(before) = &field.before {
                    conditions.extend(column.is_still(before, false)?);
                }
            }
            let (set, conditions) = (set.join(", "), conditions.join(" AND "));
            Ok(format!("UPDATE {name} SET {set} WHERE {conditions}"))
        }
        RowChange::Delete { key, before } => {
            if !has_key(columns, key) {
                return Err(key_changed());
            }
            let mut conditions = Vec::new();
            for (name, value) in key {
                let is_still = find(columns, name)?.is_still(value, true)?;
                conditions.push(is_still.ok_or_else(key_changed)?);
            }
            for (name, value) in before {
                let column = find(columns, name)?;
                if !matches!(value, Value::Cut { .. }) {
                    conditions.extend(column.is_still(value, false)?);
                }
            }
            let conditions = conditions.join(" AND ");
            Ok(format!("DELETE FROM {name} WHERE {conditions}"))
        }
    }
}

fn key_changed() -> DriverError {
    DriverError::new(
        ErrorKind::Server,
        "The key of this table has changed. Load the rows again.",
    )
}

/// Whether all columns of the key are there. Without one a statement would be about more
/// than one row.
fn has_key(columns: &[Column], key: &[(String, Value)]) -> bool {
    let mut needed = columns.iter().filter(|column| column.is_key);
    !key.is_empty() && needed.all(|column| key.iter().any(|(name, _)| *name == column.name))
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
        Some(text) => column.value(text),
    }
}
