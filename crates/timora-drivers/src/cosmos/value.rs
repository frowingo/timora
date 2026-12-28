//! Reads JSON without losing the order of its fields or digits of its numbers.

use std::fmt;

use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, SeqAccess, Visitor},
};
use timora_core::{ColumnDesign, Document, TableDesign, Value};

/// Every item has it, and it is unique within a partition key.
const ID: &str = "id";

/// The most fields that a design lists.
const FIELD_LIMIT: usize = 1_000;

pub(super) struct Item(pub Value);

impl<'de> Deserialize<'de> for Item {
    fn deserialize<D: Deserializer<'de>>(json: D) -> Result<Self, D::Error> {
        json.deserialize_any(AnyValue).map(Self)
    }
}

struct AnyValue;

impl<'de> Visitor<'de> for AnyValue {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(match value.unsigned_abs() > EXACT {
            true => digits(value.to_string()),
            false => Value::Int(value),
        })
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(match i64::try_from(value) {
            Ok(small) if value <= EXACT => Value::Int(small),
            _ => digits(value.to_string()),
        })
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(Value::Float(value))
    }

    fn visit_str<E>(self, text: &str) -> Result<Value, E> {
        Ok(Value::Text(text.to_owned()))
    }

    fn visit_string<E>(self, text: String) -> Result<Value, E> {
        Ok(Value::Text(text))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Value, A::Error> {
        let mut values = Vec::new();
        while let Some(Item(value)) = items.next_element()? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Value, A::Error> {
        let mut fields = Vec::new();
        while let Some((name, Item(value))) = entries.next_entry()? {
            fields.push((name, value));
        }
        Ok(Value::Document(Document { fields }))
    }
}

/// Above this, [`Value::Int`] is written in the way of MongoDB to keep its type. Here
/// a number is only a number.
const EXACT: u64 = 1 << 53;

fn digits(digits: String) -> Value {
    Value::Other {
        text: digits.clone(),
        json: digits,
    }
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Text(_) => "string",
        Value::Array(_) => "array",
        Value::Document(_) => "object",
        _ => "number",
    }
}

/// What some items look like, because a container has no design.
pub(super) fn design(items: &[Item]) -> TableDesign {
    struct Field {
        name: String,
        types: Vec<&'static str>,
        found: usize,
        is_null: bool,
    }
    let total = items.len();
    let mut fields: Vec<Field> = Vec::new();
    let mut left_out = false;
    for Item(item) in items {
        let Value::Document(document) = item else {
            continue;
        };
        for (name, value) in &document.fields {
            let index = match fields.iter().position(|field| field.name == *name) {
                Some(index) => index,
                None if fields.len() == FIELD_LIMIT => {
                    left_out = true;
                    continue;
                }
                None => {
                    fields.push(Field {
                        name: name.clone(),
                        types: Vec::new(),
                        found: 0,
                        is_null: false,
                    });
                    fields.len() - 1
                }
            };
            let field = &mut fields[index];
            field.found += 1;
            match type_name(value) {
                "null" => field.is_null = true,
                name if !field.types.contains(&name) => field.types.push(name),
                _ => {}
            }
        }
    }
    let columns = fields.into_iter().map(|field| ColumnDesign {
        type_name: match field.types.is_empty() {
            true => "null".into(),
            false => field.types.join(", "),
        },
        primary_key: field.name == ID,
        nullable: field.is_null || field.found < total,
        default: None,
        detail: match field.found < total {
            true => format!("In {} of {total} items", field.found),
            false => String::new(),
        },
        name: field.name,
    });
    let more = match left_out {
        true => format!(" Only the first {FIELD_LIMIT} are listed."),
        false => String::new(),
    };
    TableDesign {
        columns: columns.collect(),
        note: Some(match total {
            0 => "The container is empty.".into(),
            1 => "A container has no fixed design. These are the fields of its only item.".into(),
            _ => format!(
                "A container has no fixed design. These are the fields of {total} items.{more}"
            ),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(json: &str) -> Item {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn json_stays_as_it_is() {
        for json in [
            r#"{"z": 1, "a": [1, 2.5, null, true], "id": "ö\"", "m": {}}"#,
            "9007199254740993",
            "-9007199254740993",
            "18446744073709551615",
            "0.1",
            "123456789.12345679",
        ] {
            assert_eq!(item(json).0.to_json(), json);
        }
    }

    #[test]
    fn a_design_says_what_is_in_the_items() {
        let items = [
            item(r#"{"id": "1", "total": 1, "note": null}"#),
            item(r#"{"id": "2", "total": "2"}"#),
        ];
        let design = design(&items);
        let columns: Vec<_> = design
            .columns
            .iter()
            .map(|column| {
                let ColumnDesign {
                    name, type_name, ..
                } = column;
                (&**name, &**type_name, column.nullable, &*column.detail)
            })
            .collect();
        assert_eq!(
            columns,
            [
                ("id", "string", false, ""),
                ("total", "number, string", false, ""),
                ("note", "null", true, "In 1 of 2 items"),
            ]
        );
    }
}
