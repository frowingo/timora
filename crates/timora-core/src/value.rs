use base64::{Engine as _, engine::general_purpose::STANDARD};

/// One value in a result, close enough to the server's type to show, sort and
/// align it. Types without a native counterpart arrive as text the driver has
/// already formatted, so no precision is lost on the way.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    /// An exact decimal number, in plain digits.
    Decimal(String),
    Text(String),
    /// A date, a time or both, in ISO 8601 order.
    DateTime(String),
    /// A UUID, an object id or another opaque identifier.
    Id(String),
    Bytes(Vec<u8>),
    /// A type that only this database has.
    Other {
        /// What a cell shows.
        text: String,
        /// The value in Extended JSON, which keeps its type.
        json: String,
    },
    Array(Vec<Value>),
    Document(Document),
    /// The start of a text or of bytes that are too long to load. Whoever shows or
    /// copies it must say that the rest is missing.
    Cut {
        start: Box<Value>,
        /// The size of the whole value on the server, in bytes.
        size: u64,
    },
}

impl Value {
    /// About how much memory it takes, in bytes.
    pub fn size(&self) -> usize {
        let inside = match self {
            Self::Null | Self::Bool(_) | Self::Int(_) | Self::Float(_) => 0,
            Self::Decimal(text) | Self::Text(text) | Self::DateTime(text) | Self::Id(text) => {
                text.len()
            }
            Self::Bytes(bytes) => bytes.len(),
            Self::Other { text, json } => text.len() + json.len(),
            Self::Array(values) => values.iter().map(Self::size).sum(),
            Self::Document(document) => document.size(),
            Self::Cut { start, .. } => start.size(),
        };
        size_of::<Self>() + inside
    }

    /// Only the start, if it is a text or bytes with more than `limit` bytes. For drivers
    /// whose library loads each value whole.
    pub fn cut_to(mut self, limit: usize) -> Self {
        let size = match &mut self {
            Self::Text(text) if text.len() > limit => {
                let size = text.len();
                text.truncate(text.floor_char_boundary(limit));
                text.shrink_to_fit();
                size
            }
            Self::Bytes(bytes) if bytes.len() > limit => {
                let size = bytes.len();
                bytes.truncate(limit);
                bytes.shrink_to_fit();
                size
            }
            _ => return self,
        };
        Self::Cut {
            start: Box::new(self),
            size: size as u64,
        }
    }

    /// The value in Extended JSON on one line, so that every type of a document
    /// can be read back.
    pub fn to_json(&self) -> String {
        let mut json = String::new();
        self.write_json(&mut json, None);
        json
    }

    /// Like [`to_json`](Self::to_json), over several lines.
    pub fn to_pretty_json(&self) -> String {
        let mut json = String::new();
        self.write_json(&mut json, Some(0));
        json
    }

    /// Writes several lines if there is an `indent`, the depth of this value.
    fn write_json(&self, json: &mut String, indent: Option<usize>) {
        // Many programs read a larger number as a floating point number.
        const EXACT: u64 = 1 << 53;
        match self {
            Self::Null => json.push_str("null"),
            Self::Bool(value) => json.push_str(if *value { "true" } else { "false" }),
            Self::Int(value) if value.unsigned_abs() > EXACT => {
                wrap(json, "$numberLong", &value.to_string());
            }
            Self::Int(value) => json.push_str(&value.to_string()),
            Self::Float(value) if value.is_finite() => json.push_str(&format!("{value:?}")),
            Self::Float(value) => {
                let text = match value {
                    _ if value.is_nan() => "NaN",
                    _ if *value > 0.0 => "Infinity",
                    _ => "-Infinity",
                };
                wrap(json, "$numberDouble", text);
            }
            Self::Decimal(digits) => wrap(json, "$numberDecimal", digits),
            Self::Text(text) | Self::Id(text) => write_quoted(json, text),
            Self::DateTime(text) => {
                wrap(json, "$date", &format!("{}Z", text.replacen(' ', "T", 1)))
            }
            Self::Bytes(bytes) => {
                let base64 = STANDARD.encode(bytes);
                json.push_str(&format!(
                    "{{\"$binary\": {{\"base64\": \"{base64}\", \"subType\": \"00\"}}}}"
                ));
            }
            Self::Other { json: value, .. } => json.push_str(value),
            Self::Array(values) => {
                write_list(json, ['[', ']'], indent, values, |json, value, indent| {
                    value.write_json(json, indent);
                });
            }
            Self::Document(document) => document.write_json(json, indent),
            Self::Cut { start, .. } => start.write_json(json, indent),
        }
    }
}

impl Document {
    /// About how much memory it takes, in bytes.
    pub fn size(&self) -> usize {
        let fields = self.fields.iter();
        fields
            .map(|(name, value)| size_of::<String>() + name.len() + value.size())
            .sum()
    }

    pub fn to_json(&self) -> String {
        let mut json = String::new();
        self.write_json(&mut json, None);
        json
    }

    pub fn to_pretty_json(&self) -> String {
        let mut json = String::new();
        self.write_json(&mut json, Some(0));
        json
    }

    fn write_json(&self, json: &mut String, indent: Option<usize>) {
        write_list(
            json,
            ['{', '}'],
            indent,
            &self.fields,
            |json, (name, value), indent| {
                write_quoted(json, name);
                json.push_str(": ");
                value.write_json(json, indent);
            },
        );
    }
}

fn wrap(json: &mut String, name: &str, text: &str) {
    json.push_str(&format!("{{\"{name}\": \"{text}\"}}"));
}

fn write_list<T>(
    json: &mut String,
    [open, close]: [char; 2],
    indent: Option<usize>,
    items: &[T],
    write: impl Fn(&mut String, &T, Option<usize>),
) {
    let line = |json: &mut String, depth: usize| {
        json.push('\n');
        json.extend(std::iter::repeat_n("  ", depth));
    };
    json.push(open);
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        match indent {
            Some(depth) => line(json, depth + 1),
            None if index > 0 => json.push(' '),
            None => {}
        }
        write(json, item, indent.map(|depth| depth + 1));
    }
    if let Some(depth) = indent.filter(|_| !items.is_empty()) {
        line(json, depth);
    }
    json.push(close);
}

fn write_quoted(json: &mut String, text: &str) {
    json.push('"');
    for character in text.chars() {
        match character {
            '"' => json.push_str("\\\""),
            '\\' => json.push_str("\\\\"),
            '\n' => json.push_str("\\n"),
            '\r' => json.push_str("\\r"),
            '\t' => json.push_str("\\t"),
            character if u32::from(character) < 0x20 => {
                json.push_str(&format!("\\u{:04x}", u32::from(character)));
            }
            character => json.push(character),
        }
    }
    json.push('"');
}

/// A document's fields, in the order the server returned them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document {
    pub fields: Vec<(String, Value)>,
}

/// A table row, with one value per column.
pub type Row = Vec<Value>;

/// A column of a table result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    /// May be empty: `SELECT 1` has a column without a name.
    pub name: String,
    /// The server's name for the type, such as `nvarchar`.
    pub type_name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_become_extended_json() {
        let document = Document {
            fields: vec![
                ("a \"b\"".into(), Value::Int(1 << 53)),
                ("long".into(), Value::Int((1 << 53) + 1)),
                ("empty".into(), Value::Array(Vec::new())),
                (
                    "list".into(),
                    Value::Array(vec![Value::Float(2.0), Value::Text("\n\u{1}".into())]),
                ),
                ("date".into(), Value::DateTime("2024-03-01 10:00:00".into())),
            ],
        };
        assert_eq!(
            document.to_json(),
            r#"{"a \"b\"": 9007199254740992, "long": {"$numberLong": "9007199254740993"}, "empty": [], "list": [2.0, "\n\u0001"], "date": {"$date": "2024-03-01T10:00:00Z"}}"#
        );
        let list = Document {
            fields: document.fields[2..4].to_vec(),
        };
        assert_eq!(
            list.to_pretty_json(),
            "{\n  \"empty\": [],\n  \"list\": [\n    2.0,\n    \"\\n\\u0001\"\n  ]\n}"
        );
        assert_eq!(Document::default().to_pretty_json(), "{}");
    }
}
