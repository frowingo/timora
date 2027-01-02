//! Reading some rows of a table to change them, and writing the changes.

use crate::{DriverError, Table, Value};

/// Some rows of one table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowsRequest {
    pub database: String,
    pub table: Table,
    pub limit: usize,
    pub filter: Option<Filter>,
}

/// Which rows to read. The driver turns the text into a value of the column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    pub column: String,
    pub comparison: Comparison,
    pub value: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Comparison {
    #[default]
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    Contains,
    IsNull,
    IsNotNull,
}

impl Comparison {
    pub const ALL: [Self; 9] = [
        Self::Equal,
        Self::NotEqual,
        Self::Less,
        Self::LessOrEqual,
        Self::Greater,
        Self::GreaterOrEqual,
        Self::Contains,
        Self::IsNull,
        Self::IsNotNull,
    ];

    pub fn needs_value(self) -> bool {
        !matches!(self, Self::IsNull | Self::IsNotNull)
    }
}

/// Rows with what is needed to change them.
#[derive(Clone, Debug, PartialEq)]
pub struct EditableRows {
    pub columns: Vec<EditColumn>,
    /// One value for each column. `None` for a field that a document does not have.
    pub rows: Vec<Vec<Option<Value>>>,
    /// Why these rows cannot be changed. New ones can still be added.
    pub read_only: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditColumn {
    pub name: String,
    pub type_name: String,
    /// Its value identifies the row, alone or with others.
    pub is_key: bool,
    /// Holds text, so an empty text is a value and not a missing one.
    pub is_text: bool,
    pub nullable: bool,
    /// The value of a row that exists can be changed.
    pub can_update: bool,
    /// A new row can have a value here. If not, the server fills it in.
    pub can_insert: bool,
}

/// Changes to one table, in order.
#[derive(Clone, Debug, PartialEq)]
pub struct RowChanges {
    pub database: String,
    pub table: Table,
    pub changes: Vec<RowChange>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RowChange {
    Update {
        /// The key columns with their values as they were read.
        key: Vec<(String, Value)>,
        fields: Vec<FieldChange>,
    },
    /// Columns that are left out get their default.
    Insert { fields: Vec<FieldChange> },
    Delete {
        /// As in an update.
        key: Vec<(String, Value)>,
        /// What the other columns had. If one of them differs now, somebody else changed
        /// the row, and it has to stay. Values that cannot be compared are left out, and
        /// so are fields that a document did not have.
        before: Vec<(String, Value)>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldChange {
    pub column: String,
    /// The type of the column as [`EditColumn`] named it.
    pub type_name: String,
    /// What was read, to notice that somebody else changed it. `None` for a field
    /// that did not exist.
    pub before: Option<Value>,
    /// What the user typed. `None` is NULL.
    pub after: Option<String>,
}

/// How writing changes went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    /// The changes that are in the database now: this many from the start. With an
    /// error it is 0 on a database that undoes them together.
    pub count: usize,
    pub error: Option<DriverError>,
}
