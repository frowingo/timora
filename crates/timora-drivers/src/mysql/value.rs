//! Turns what the server sends into Timora's own values.

use mysql_async::{
    Column as ServerColumn, Value as ServerValue,
    consts::{ColumnFlags, ColumnType},
};
use timora_core::{Column, Row, Value};

/// The number of the character set of bytes that are not text.
const BINARY: u16 = 63;

pub(super) fn columns(columns: &[ServerColumn]) -> Vec<Column> {
    let columns = columns.iter().map(|column| Column {
        name: column.name_str().into_owned(),
        type_name: type_name(column),
    });
    columns.collect()
}

/// Of a text or bytes with more than `limit` bytes only the start is kept.
pub(super) fn row(row: mysql_async::Row, columns: &[ServerColumn], limit: usize) -> Row {
    let values = row.unwrap_raw().into_iter().zip(columns);
    values
        .map(|(data, column)| match data {
            // Without a prepared statement every value is text.
            Some(ServerValue::Bytes(bytes)) => value(bytes, column).cut_to(limit),
            _ => Value::Null,
        })
        .collect()
}

fn value(bytes: Vec<u8>, column: &ServerColumn) -> Value {
    use ColumnType as T;
    let kind = column.column_type();
    match kind {
        T::MYSQL_TYPE_BIT => return bits(&bytes, column.column_length()),
        T::MYSQL_TYPE_GEOMETRY => return Value::Bytes(bytes),
        _ if is_binary(column) => return Value::Bytes(bytes),
        _ => {}
    }
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    match kind {
        T::MYSQL_TYPE_TINY
        | T::MYSQL_TYPE_SHORT
        | T::MYSQL_TYPE_INT24
        | T::MYSQL_TYPE_LONG
        | T::MYSQL_TYPE_LONGLONG
        | T::MYSQL_TYPE_YEAR => match text.parse() {
            Ok(number) => Value::Int(number),
            // Without a sign it can be larger, and with `ZEROFILL` it is still a number.
            Err(_) => Value::Decimal(text),
        },
        T::MYSQL_TYPE_FLOAT | T::MYSQL_TYPE_DOUBLE => match text.parse() {
            Ok(number) => Value::Float(number),
            Err(_) => Value::Text(text),
        },
        T::MYSQL_TYPE_DECIMAL | T::MYSQL_TYPE_NEWDECIMAL => Value::Decimal(text),
        T::MYSQL_TYPE_DATE
        | T::MYSQL_TYPE_NEWDATE
        | T::MYSQL_TYPE_TIME
        | T::MYSQL_TYPE_TIME2
        | T::MYSQL_TYPE_DATETIME
        | T::MYSQL_TYPE_DATETIME2
        | T::MYSQL_TYPE_TIMESTAMP
        | T::MYSQL_TYPE_TIMESTAMP2 => Value::DateTime(text),
        _ => Value::Text(text),
    }
}

fn is_string(kind: ColumnType) -> bool {
    use ColumnType as T;
    matches!(
        kind,
        T::MYSQL_TYPE_STRING
            | T::MYSQL_TYPE_VAR_STRING
            | T::MYSQL_TYPE_VARCHAR
            | T::MYSQL_TYPE_TINY_BLOB
            | T::MYSQL_TYPE_BLOB
            | T::MYSQL_TYPE_MEDIUM_BLOB
            | T::MYSQL_TYPE_LONG_BLOB
    )
}

fn is_binary(column: &ServerColumn) -> bool {
    column.character_set() == BINARY && is_string(column.column_type())
}

/// `bit(1)` is how MySQL stores yes and no. Longer ones are numbers.
fn bits(bytes: &[u8], length: u32) -> Value {
    let number = bytes
        .iter()
        .fold(0_u64, |number, byte| number << 8 | u64::from(*byte));
    match i64::try_from(number) {
        Ok(number) if length == 1 => Value::Bool(number == 1),
        Ok(number) => Value::Int(number),
        Err(_) => Value::Decimal(number.to_string()),
    }
}

fn type_name(column: &ServerColumn) -> String {
    use ColumnType as T;
    let flags = column.flags();
    let is_binary = is_binary(column);
    let name = match column.column_type() {
        _ if flags.contains(ColumnFlags::ENUM_FLAG) => "enum",
        _ if flags.contains(ColumnFlags::SET_FLAG) => "set",
        T::MYSQL_TYPE_NULL => "null",
        T::MYSQL_TYPE_BIT => "bit",
        T::MYSQL_TYPE_TINY => "tinyint",
        T::MYSQL_TYPE_SHORT => "smallint",
        T::MYSQL_TYPE_INT24 => "mediumint",
        T::MYSQL_TYPE_LONG => "int",
        T::MYSQL_TYPE_LONGLONG => "bigint",
        T::MYSQL_TYPE_FLOAT => "float",
        T::MYSQL_TYPE_DOUBLE => "double",
        T::MYSQL_TYPE_DECIMAL | T::MYSQL_TYPE_NEWDECIMAL => "decimal",
        T::MYSQL_TYPE_DATE | T::MYSQL_TYPE_NEWDATE => "date",
        T::MYSQL_TYPE_TIME | T::MYSQL_TYPE_TIME2 => "time",
        T::MYSQL_TYPE_DATETIME | T::MYSQL_TYPE_DATETIME2 => "datetime",
        T::MYSQL_TYPE_TIMESTAMP | T::MYSQL_TYPE_TIMESTAMP2 => "timestamp",
        // It has the flag for numbers without a sign.
        T::MYSQL_TYPE_YEAR => return "year".into(),
        T::MYSQL_TYPE_JSON => "json",
        T::MYSQL_TYPE_GEOMETRY => "geometry",
        T::MYSQL_TYPE_STRING if is_binary => "binary",
        T::MYSQL_TYPE_STRING => "char",
        T::MYSQL_TYPE_VAR_STRING | T::MYSQL_TYPE_VARCHAR if is_binary => "varbinary",
        T::MYSQL_TYPE_VAR_STRING | T::MYSQL_TYPE_VARCHAR => "varchar",
        kind if is_string(kind) && is_binary => "blob",
        kind if is_string(kind) => "text",
        _ => "unknown",
    };
    let is_number = matches!(
        column.column_type(),
        T::MYSQL_TYPE_TINY
            | T::MYSQL_TYPE_SHORT
            | T::MYSQL_TYPE_INT24
            | T::MYSQL_TYPE_LONG
            | T::MYSQL_TYPE_LONGLONG
    );
    match is_number && flags.contains(ColumnFlags::UNSIGNED_FLAG) {
        true => format!("{name} unsigned"),
        false => name.into(),
    }
}
