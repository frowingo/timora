//! What the fields of documents are, and how text becomes a value of one.

use bson::{Binary, Bson, Document as BsonDocument, RawDocumentBuf, doc, spec::BinarySubtype};
use timora_core::{
    ColumnDesign, Comparison, DriverError, EditColumn, EditableRows, ErrorKind, Filter,
    TableDesign, Value,
};

use super::{shell, value};

/// Some collections use data as names, and then every document has other fields.
const FIELD_LIMIT: usize = 200;

/// The field that identifies a document.
pub(super) const ID: &str = "_id";

/// A field, as some documents have it.
struct Field {
    name: String,
    /// The types with how often each was there, without null.
    types: Vec<(&'static str, usize)>,
    /// How many documents have it, also as null.
    found: usize,
    is_null: bool,
}

impl Field {
    /// The type that most documents have.
    fn main_type(&self) -> &'static str {
        let most = self.types.iter().rev().max_by_key(|(_, count)| *count);
        most.map_or("string", |(name, _)| name)
    }
}

/// The fields of these documents in the order they appear, and whether there are
/// more than are listed.
fn fields(documents: &[RawDocumentBuf]) -> Result<(Vec<Field>, bool), DriverError> {
    let (mut fields, mut left_out) = (Vec::<Field>::new(), false);
    for document in documents {
        for field in document.iter() {
            let (name, value) = field.map_err(value::unreadable)?;
            let index = fields.iter().position(|field| field.name == name.as_str());
            let index = match index {
                Some(index) => index,
                None if fields.len() == FIELD_LIMIT => {
                    left_out = true;
                    continue;
                }
                None => {
                    fields.push(Field {
                        name: name.as_str().to_owned(),
                        types: Vec::new(),
                        found: 0,
                        is_null: false,
                    });
                    fields.len() - 1
                }
            };
            let field = &mut fields[index];
            field.found += 1;
            let type_name = value::type_name(value);
            if type_name == value::NULL {
                field.is_null = true;
                continue;
            }
            let mut types = field.types.iter_mut();
            match types.find(|(known, _)| *known == type_name) {
                Some((_, count)) => *count += 1,
                None => field.types.push((type_name, 1)),
            }
        }
    }
    Ok((fields, left_out))
}

/// Collections have no design, so it is what some documents look like.
pub(super) fn design(documents: &[RawDocumentBuf]) -> Result<TableDesign, DriverError> {
    let total = documents.len();
    let (fields, left_out) = fields(documents)?;
    let columns = fields.into_iter().map(|field| ColumnDesign {
        type_name: match field.types.is_empty() {
            true => value::NULL.into(),
            false => {
                let types: Vec<_> = field.types.iter().map(|(name, _)| *name).collect();
                types.join(", ")
            }
        },
        primary_key: field.name == ID,
        nullable: field.is_null || field.found < total,
        default: None,
        detail: match field.found < total {
            true => format!("In {} of {total} documents", field.found),
            false => String::new(),
        },
        name: field.name,
    });
    let more = match left_out {
        true => format!(" Only the first {FIELD_LIMIT} are listed."),
        false => String::new(),
    };
    Ok(TableDesign {
        columns: columns.collect(),
        note: Some(match total {
            0 => "The collection is empty.".into(),
            1 => "A collection has no fixed design. These are the fields of its only document \
                  that was read."
                .to_owned(),
            _ => format!(
                "A collection has no fixed design. These are the fields of {total} documents.{more}"
            ),
        }),
    })
}

pub(super) fn rows(documents: &[RawDocumentBuf]) -> Result<EditableRows, DriverError> {
    let (mut fields, _) = fields(documents)?;
    if fields.is_empty() {
        // A first document needs at least somewhere to start.
        fields.push(Field {
            name: ID.into(),
            types: vec![("objectId", 1)],
            found: 0,
            is_null: false,
        });
    }
    let columns: Vec<_> = fields
        .iter()
        .map(|field| {
            let type_name = field.main_type();
            let is_id = field.name == ID;
            let writable = can_be_set(&field.name) && is_writable(type_name);
            EditColumn {
                name: field.name.clone(),
                type_name: type_name.into(),
                is_key: is_id,
                is_text: type_name == "string",
                nullable: !is_id,
                can_update: writable && !is_id,
                can_insert: writable,
            }
        })
        .collect();
    let rows = documents.iter().map(|document| {
        let read = value::document(document)?;
        let mut values: Vec<_> = columns.iter().map(|_| None).collect();
        for (name, value) in read.fields {
            if let Some(index) = columns.iter().position(|column| column.name == name) {
                values[index] = Some(value);
            }
        }
        Ok(values)
    });
    Ok(EditableRows {
        rows: rows.collect::<Result<_, DriverError>>()?,
        columns,
        read_only: None,
    })
}

/// In an update these characters have a meaning.
pub(super) fn can_be_set(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('$') && !name.contains('.')
}

fn is_writable(type_name: &str) -> bool {
    matches!(
        type_name,
        "string"
            | "int"
            | "long"
            | "double"
            | "decimal"
            | "bool"
            | "date"
            | "objectId"
            | "uuid"
            | "object"
            | "array"
    )
}

/// The value of the type with this name that a text stands for.
pub(super) fn typed(text: &str, type_name: &str) -> Option<Bson> {
    let short = text.trim();
    match type_name {
        "string" => Some(Bson::String(text.to_owned())),
        "int" | "long" => match short.parse::<i64>() {
            Ok(whole) => Some(match i32::try_from(whole) {
                Ok(small) if type_name == "int" => Bson::Int32(small),
                _ => Bson::Int64(whole),
            }),
            Err(_) => number(short),
        },
        "double" => number(short),
        "decimal" => short.parse().ok().map(Bson::Decimal128),
        "bool" => match short {
            "true" => Some(Bson::Boolean(true)),
            "false" => Some(Bson::Boolean(false)),
            _ => None,
        },
        "date" => shell::date(short).map(Bson::DateTime),
        "objectId" => short.parse().ok().map(Bson::ObjectId),
        "uuid" => bson::Uuid::parse_str(short).ok().map(|id| {
            Bson::Binary(Binary {
                subtype: BinarySubtype::Uuid,
                bytes: id.bytes().to_vec(),
            })
        }),
        "object" => shell::value(short)
            .ok()
            .filter(|value| matches!(value, Bson::Document(_))),
        "array" => shell::value(short)
            .ok()
            .filter(|value| matches!(value, Bson::Array(_))),
        _ => None,
    }
}

fn number(text: &str) -> Option<Bson> {
    let number = text.parse::<f64>().ok()?;
    number.is_finite().then_some(Bson::Double(number))
}

pub(super) fn written(name: &str, text: &str, type_name: &str) -> Result<Bson, DriverError> {
    typed(text, type_name).ok_or_else(|| {
        let what = match type_name {
            "int" | "long" | "double" | "decimal" => "a number",
            "bool" => "true or false",
            "date" => "a date such as 2024-03-01 10:00",
            "objectId" => "an ObjectId, which has 24 digits from 0 to f",
            "uuid" => "a UUID",
            "object" => "a document such as { \"city\": \"İzmir\" }",
            "array" => "a list such as [1, 2]",
            _ => "something Timora can write here",
        };
        DriverError::new(
            ErrorKind::Server,
            format!("The field “{name}” needs {what}."),
        )
    })
}

/// A value as it was read, for a filter.
pub(super) fn read_back(value: &Value) -> Result<Bson, DriverError> {
    shell::value(&value.to_json())
}

/// Documents do not say what type a field has, so the text is compared as everything
/// that it can be.
pub(super) fn filter(filter: &Filter) -> BsonDocument {
    let meanings = || -> Vec<Bson> {
        const TYPES: [&str; 6] = ["string", "long", "bool", "date", "objectId", "uuid"];
        let types = TYPES.iter();
        types
            .filter_map(|name| typed(&filter.value, name))
            .collect()
    };
    let any_of = |operator: &str| {
        let each = meanings().into_iter();
        let each = each.map(|value| doc! { &filter.column: { operator: value } });
        doc! { "$or": each.collect::<Vec<_>>() }
    };
    let field = &filter.column;
    match filter.comparison {
        Comparison::Equal => doc! { field: { "$in": meanings() } },
        Comparison::NotEqual => doc! { field: { "$nin": meanings() } },
        Comparison::Less => any_of("$lt"),
        Comparison::LessOrEqual => any_of("$lte"),
        Comparison::Greater => any_of("$gt"),
        Comparison::GreaterOrEqual => any_of("$gte"),
        Comparison::Contains => {
            let mut pattern = String::new();
            for character in filter.value.chars() {
                if character.is_ascii_punctuation() {
                    pattern.push('\\');
                }
                pattern.push(character);
            }
            doc! { field: { "$regex": pattern, "$options": "i" } }
        }
        // Also where the field is missing.
        Comparison::IsNull => doc! { field: null },
        Comparison::IsNotNull => doc! { field: { "$ne": null } },
    }
}

pub(super) fn is_same(before: Option<&Value>, now: Option<&Bson>) -> bool {
    let now = now.map(|now| {
        let raw = bson::RawBson::try_from(now.clone()).ok()?;
        value::value(raw.as_raw_bson_ref()).ok()
    });
    match (before, now) {
        (None, None) => true,
        (Some(before), Some(Some(now))) => *before == now,
        _ => false,
    }
}

pub(super) fn type_of(value: &Bson) -> &'static str {
    let raw = bson::RawBson::try_from(value.clone());
    raw.map_or(value::NULL, |raw| value::type_name(raw.as_raw_bson_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_becomes_a_value_of_the_type() {
        let cases = [
            ("5", "int", Some(Bson::Int32(5))),
            ("5", "long", Some(Bson::Int64(5))),
            ("3000000000", "int", Some(Bson::Int64(3_000_000_000))),
            ("5.5", "int", Some(Bson::Double(5.5))),
            ("5", "double", Some(Bson::Double(5.))),
            ("5", "string", Some(Bson::String("5".into()))),
            (" ", "string", Some(Bson::String(" ".into()))),
            ("true", "bool", Some(Bson::Boolean(true))),
            ("[1]", "array", Some(Bson::Array(vec![Bson::Int32(1)]))),
            ("{ a: 1 }", "object", Some(doc! { "a": 1 }.into())),
            ("{ a: 1 }", "array", None),
            ("{ a: 1 } x", "object", None),
            ("yes", "bool", None),
            ("five", "int", None),
            ("NaN", "double", None),
            ("x", "regex", None),
        ];
        for (text, type_name, value) in cases {
            assert_eq!(typed(text, type_name), value, "{text} as {type_name}");
        }
        let date = typed("2024-03-01 10:00:00.12", "date").unwrap();
        assert_eq!(type_of(&date), "date");
        assert!(is_same(
            Some(&Value::DateTime("2024-03-01 10:00:00.12".into())),
            Some(&date)
        ));
    }
}
