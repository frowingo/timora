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
    Array(Vec<Value>),
    Document(Document),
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
