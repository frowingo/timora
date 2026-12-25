//! Turns BSON into values without losing anything.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bson::{
    DateTime,
    raw::{RawArray, RawBsonRef, RawDocument},
    spec::BinarySubtype,
};
use timora_core::{Document, DriverError, ErrorKind, Value};

pub(super) fn document(document: &RawDocument) -> Result<Document, DriverError> {
    let fields = document.iter().map(|field| {
        let (name, field) = field.map_err(unreadable)?;
        Ok((name.as_str().to_owned(), value(field)?))
    });
    Ok(Document {
        fields: fields.collect::<Result<_, DriverError>>()?,
    })
}

fn array(array: &RawArray) -> Result<Value, DriverError> {
    let values = array
        .into_iter()
        .map(|item| value(item.map_err(unreadable)?));
    Ok(Value::Array(values.collect::<Result<_, _>>()?))
}

pub(super) fn unreadable(_: impl std::error::Error) -> DriverError {
    DriverError::new(
        ErrorKind::Server,
        "A document has a value that Timora cannot read, such as text that is not UTF-8.",
    )
}

pub(super) fn value(value: RawBsonRef<'_>) -> Result<Value, DriverError> {
    Ok(match value {
        RawBsonRef::Null => Value::Null,
        RawBsonRef::Boolean(value) => Value::Bool(value),
        RawBsonRef::Int32(value) => Value::Int(value.into()),
        RawBsonRef::Int64(value) => Value::Int(value),
        RawBsonRef::Double(value) => Value::Float(value),
        RawBsonRef::String(text) => Value::Text(text.to_owned()),
        RawBsonRef::Array(items) => array(items)?,
        RawBsonRef::Document(fields) => Value::Document(document(fields)?),
        RawBsonRef::Decimal128(value) => decimal(value.to_string()),
        RawBsonRef::DateTime(time) => date(time),
        RawBsonRef::ObjectId(id) => {
            let id = id.to_hex();
            other(id.clone(), "$oid", &quoted(&id))
        }
        RawBsonRef::Binary(binary) => bytes(binary.subtype, binary.bytes),
        RawBsonRef::RegularExpression(regex) => {
            let (pattern, options) = (regex.pattern.as_str(), regex.options.as_str());
            let json = format!(
                "{{\"pattern\": {}, \"options\": {}}}",
                quoted(pattern),
                quoted(options)
            );
            other(format!("/{pattern}/{options}"), "$regularExpression", &json)
        }
        RawBsonRef::Timestamp(time) => {
            let (time, increment) = (time.time, time.increment);
            let json = format!("{{\"t\": {time}, \"i\": {increment}}}");
            other(
                format!("Timestamp({time}, {increment})"),
                "$timestamp",
                &json,
            )
        }
        RawBsonRef::JavaScriptCode(code) => other(code.to_owned(), "$code", &quoted(code)),
        RawBsonRef::JavaScriptCodeWithScope(code) => {
            let scope = Value::Document(document(code.scope)?).to_json();
            Value::Other {
                text: code.code.to_owned(),
                json: format!("{{\"$code\": {}, \"$scope\": {scope}}}", quoted(code.code)),
            }
        }
        RawBsonRef::Symbol(symbol) => other(symbol.to_owned(), "$symbol", &quoted(symbol)),
        RawBsonRef::Undefined => other("undefined".into(), "$undefined", "true"),
        RawBsonRef::MaxKey => other("MaxKey".into(), "$maxKey", "1"),
        RawBsonRef::MinKey => other("MinKey".into(), "$minKey", "1"),
        RawBsonRef::DbPointer(_) => {
            // Its parts are only in the general form of the value.
            let whole = bson::Bson::try_from(value).map_err(unreadable)?;
            let json = whole.into_canonical_extjson().to_string();
            Value::Other {
                text: json.clone(),
                json,
            }
        }
    })
}

/// The name of the type of a null.
pub(super) const NULL: &str = "null";

/// The name of the type, as in `$type` of MongoDB, apart from `uuid`.
pub(super) fn type_name(value: RawBsonRef<'_>) -> &'static str {
    match value {
        RawBsonRef::Null | RawBsonRef::Undefined => NULL,
        RawBsonRef::Boolean(_) => "bool",
        RawBsonRef::Int32(_) => "int",
        RawBsonRef::Int64(_) => "long",
        RawBsonRef::Double(_) => "double",
        RawBsonRef::String(_) => "string",
        RawBsonRef::Array(_) => "array",
        RawBsonRef::Document(_) => "object",
        RawBsonRef::Decimal128(_) => "decimal",
        RawBsonRef::DateTime(_) => "date",
        RawBsonRef::ObjectId(_) => "objectId",
        RawBsonRef::Binary(binary) if binary.subtype == BinarySubtype::Uuid => "uuid",
        RawBsonRef::Binary(_) => "binData",
        RawBsonRef::RegularExpression(_) => "regex",
        RawBsonRef::Timestamp(_) => "timestamp",
        RawBsonRef::JavaScriptCode(_) | RawBsonRef::JavaScriptCodeWithScope(_) => "javascript",
        RawBsonRef::Symbol(_) => "symbol",
        RawBsonRef::MaxKey => "maxKey",
        RawBsonRef::MinKey => "minKey",
        RawBsonRef::DbPointer(_) => "dbPointer",
    }
}

/// A value in Extended JSON: an object with only this field.
fn other(text: String, name: &str, json: &str) -> Value {
    Value::Other {
        text,
        json: format!("{{\"{name}\": {json}}}"),
    }
}

fn quoted(text: &str) -> String {
    Value::Text(text.to_owned()).to_json()
}

/// Digits stay a number. An exponent says how exact the number is, and `NaN` has
/// no digits, so those keep the way they are written.
fn decimal(text: String) -> Value {
    let plain = |c: char| c.is_ascii_digit() || c == '-' || c == '.';
    match text.chars().all(plain) {
        true => Value::Decimal(text),
        false => {
            let json = quoted(&text);
            other(text, "$numberDecimal", &json)
        }
    }
}

/// In UTC, as MongoDB stores it.
fn date(time: DateTime) -> Value {
    let milliseconds = time.timestamp_millis();
    let text = time.try_to_rfc3339_string().ok();
    // `bson` writes the last date it can for one that is later.
    let text = text.filter(|text| DateTime::parse_rfc3339_str(text).is_ok_and(|read| read == time));
    match text {
        Some(text) => Value::DateTime(text.trim_end_matches('Z').replacen('T', " ", 1)),
        None => other(
            format!("Date({milliseconds})"),
            "$date",
            &format!("{{\"$numberLong\": \"{milliseconds}\"}}"),
        ),
    }
}

fn bytes(subtype: BinarySubtype, bytes: &[u8]) -> Value {
    let hex = |bytes: &[u8]| -> String { bytes.iter().map(|byte| format!("{byte:02x}")).collect() };
    match (subtype, bytes.len()) {
        (BinarySubtype::Generic, _) => Value::Bytes(bytes.to_vec()),
        (BinarySubtype::Uuid, 16) => {
            let parts = [0..4, 4..6, 6..8, 8..10, 10..16].map(|part| hex(&bytes[part]));
            let text = parts.join("-");
            let json = quoted(&text);
            other(text, "$uuid", &json)
        }
        (subtype, _) => {
            let subtype = u8::from(subtype);
            let base64 = STANDARD.encode(bytes);
            other(
                format!("Binary({subtype}, 0x{})", hex(bytes).to_uppercase()),
                "$binary",
                &format!("{{\"base64\": \"{base64}\", \"subType\": \"{subtype:02x}\"}}"),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use bson::{
        Binary, Bson, JavaScriptCodeWithScope, RawDocumentBuf, Regex, Timestamp, doc, oid::ObjectId,
    };

    use super::*;

    /// Another reader has to get back what was there, type by type.
    #[test]
    fn extended_json_keeps_every_type() {
        let id = ObjectId::parse_str("65f0c1a2b3c4d5e6f7a8b9c0").unwrap();
        let binary = |subtype, bytes: &[u8]| {
            Bson::Binary(Binary {
                subtype,
                bytes: bytes.to_vec(),
            })
        };
        let dates = [0, 1_709_287_200_123, -1, 253_402_300_800_000, i64::MIN]
            .map(DateTime::from_millis)
            .to_vec();
        let decimals = ["1.10", "1E+3", "NaN", "-Infinity", "0.000"]
            .map(|text| Bson::Decimal128(text.parse().unwrap()))
            .to_vec();
        let document = doc! {
            "null": null,
            "bool": true,
            "int": 5,
            "long": i64::MAX,
            "low": i64::MIN,
            "double": 5.0,
            "small": 1e-300,
            "infinite": f64::NEG_INFINITY,
            "text": "a \"b\"\n\u{1}ç😀",
            "array": [1, [], { "a": null }],
            "nested": { "$odd": { "": 1.5 } },
            "id": id,
            "dates": dates,
            "decimals": decimals,
            "bytes": binary(BinarySubtype::Generic, &[0, 255]),
            "none": binary(BinarySubtype::Generic, &[]),
            "uuid": binary(BinarySubtype::Uuid, &[7; 16]),
            "old uuid": binary(BinarySubtype::UuidOld, &[7; 16]),
            "own": binary(BinarySubtype::UserDefined(200), &[1]),
            "regex": Regex { pattern: "a/\"b".try_into().unwrap(), options: "i".try_into().unwrap() },
            "code": Bson::JavaScriptCode("f()".into()),
            "scoped": JavaScriptCodeWithScope { code: "f()".into(), scope: doc! { "a": id } },
            "timestamp": Timestamp { time: 7, increment: 9 },
            "symbol": Bson::Symbol("s".into()),
            "undefined": Bson::Undefined,
            "min": Bson::MinKey,
            "max": Bson::MaxKey,
        };
        let raw = RawDocumentBuf::try_from(&document).unwrap();
        let json = Value::Document(super::document(&raw).unwrap()).to_json();
        let read: serde_json::Value = serde_json::from_str(&json).unwrap();
        let read = Bson::try_from(read).unwrap();
        assert_eq!(read, Bson::Document(document), "{json}");
    }

    #[test]
    fn cells_show_what_people_expect() {
        let raw = RawDocumentBuf::try_from(&doc! {
            "id": ObjectId::parse_str("65f0c1a2b3c4d5e6f7a8b9c0").unwrap(),
            "date": DateTime::from_millis(1_709_287_200_120),
        })
        .unwrap();
        let fields = document(&raw).unwrap().fields;
        let Value::Other { text, .. } = &fields[0].1 else {
            panic!("{fields:?}");
        };
        assert_eq!(text, "65f0c1a2b3c4d5e6f7a8b9c0");
        assert_eq!(
            fields[1].1,
            Value::DateTime("2024-03-01 10:00:00.12".into())
        );
    }
}
