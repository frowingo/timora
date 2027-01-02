//! What a driver can say about the text of a query without asking the server.

use std::ops::Range;

use crate::Table;

/// A statement that changes or deletes rows of a table and does not say which ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unconditional {
    /// It deletes them. Otherwise it changes them.
    pub deletes: bool,
    /// The table as the query names it. Can be empty.
    pub table: String,
    /// The line of the text it begins on, starting at 1.
    pub line: u32,
}

/// Which names fit at a place of a query, where the user is writing one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WantedNames {
    /// The bytes that the chosen name replaces: what is written of it so far.
    pub range: Range<usize>,
    /// The part that is written, without quotes.
    pub written: String,
    pub names: Names,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Names {
    /// Tables and views, all of them or those of one schema.
    Tables { schema: Option<String> },
    /// The columns of these tables. The names are as the query has them, which can
    /// differ in case, and not every one must exist.
    Columns(Vec<Table>),
}
