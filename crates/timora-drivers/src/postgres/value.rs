//! Turns the text that the server sends into Timora's own values.

use timora_core::Value;
use tokio_postgres::types::{Kind, Type};

/// Values of this type, or of the one a domain is based on.
pub(super) fn base(type_: &Type) -> &Type {
    match type_.kind() {
        Kind::Domain(inner) => base(inner),
        _ => type_,
    }
}

/// The name as in a script: `int4[]` and not `_int4`.
pub(super) fn type_name(type_: &Type) -> String {
    match type_.kind() {
        Kind::Array(element) => format!("{}[]", element.name()),
        _ => type_.name().to_owned(),
    }
}

/// Whether the text of a value leads to the same value again, and the server can
/// compare two of them.
pub(super) fn is_exact(type_id: u32) -> bool {
    is_number(type_id)
        || is_time(type_id)
        || [
            Type::BOOL,
            Type::TEXT,
            Type::VARCHAR,
            Type::BPCHAR,
            Type::UUID,
            Type::BYTEA,
        ]
        .iter()
        .any(|known| known.oid() == type_id)
}

fn is_number(type_id: u32) -> bool {
    is_integer(type_id)
        || [Type::FLOAT4, Type::FLOAT8, Type::NUMERIC]
            .iter()
            .any(|known| known.oid() == type_id)
}

fn is_integer(type_id: u32) -> bool {
    [Type::INT2, Type::INT4, Type::INT8, Type::OID]
        .iter()
        .any(|known| known.oid() == type_id)
}

fn is_time(type_id: u32) -> bool {
    [
        Type::DATE,
        Type::TIME,
        Type::TIMETZ,
        Type::TIMESTAMP,
        Type::TIMESTAMPTZ,
    ]
    .iter()
    .any(|known| known.oid() == type_id)
}

/// Whatever does not look as expected stays the text that it is.
pub(super) fn value(type_id: u32, text: &str) -> Value {
    let known = if is_integer(type_id) {
        text.parse().ok().map(Value::Int)
    } else if is_time(type_id) {
        Some(Value::DateTime(text.into()))
    } else if type_id == Type::BOOL.oid() {
        match text {
            "t" => Some(Value::Bool(true)),
            "f" => Some(Value::Bool(false)),
            _ => None,
        }
    } else if type_id == Type::NUMERIC.oid() {
        // It can also be `NaN` or `Infinity`.
        let has_digit = text.bytes().any(|byte| byte.is_ascii_digit());
        has_digit.then(|| Value::Decimal(text.into()))
    } else if is_number(type_id) {
        text.parse().ok().map(Value::Float)
    } else if type_id == Type::UUID.oid() {
        Some(Value::Id(text.into()))
    } else if type_id == Type::BYTEA.oid() {
        bytes(text).map(Value::Bytes)
    } else {
        None
    };
    known.unwrap_or_else(|| Value::Text(text.into()))
}

fn bytes(text: &str) -> Option<Vec<u8>> {
    let digits = text.strip_prefix("\\x")?.as_bytes();
    let digit = |byte: u8| char::from(byte).to_digit(16);
    digits
        .chunks(2)
        .map(|pair| match pair {
            [high, low] => u8::try_from(digit(*high)? * 16 + digit(*low)?).ok(),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unexpected_text_stays_as_it_is() {
        for (type_, text) in [
            (Type::BOOL, "yes"),
            (Type::INT4, "1.5"),
            (Type::NUMERIC, "NaN"),
            (Type::BYTEA, "\\x0"),
            (Type::BYTEA, "\\xéé"),
            (Type::BYTEA, "a\\000"),
        ] {
            assert_eq!(value(type_.oid(), text), Value::Text(text.into()));
        }
        assert_eq!(
            value(Type::BYTEA.oid(), "\\x00fF"),
            Value::Bytes(vec![0, 255])
        );
    }
}
