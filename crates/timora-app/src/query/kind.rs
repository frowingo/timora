//! What a tab contains, which decides its colours and its controls.

use std::path::Path;

use serde::{Deserialize, Serialize};
use timora_core::{DatabaseKind, QueryLanguage};

use super::json;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Sql,
    /// A query as in the MongoDB shell.
    MongoDb,
    Json,
    Text,
}

/// What decided the kind of a tab without a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decided {
    /// The text, so the kind follows it.
    #[default]
    Content,
    /// Running it, so it is a query until the tab is emptied.
    Run,
    /// The user, so it never changes by itself.
    User,
}

/// Words that start a statement, also with others in between.
const STATEMENTS: &[&str] = &[
    "ALTER",
    "BACKUP",
    "BEGIN",
    "BULK",
    "CLOSE",
    "COMMIT",
    "CREATE",
    "DBCC",
    "DEALLOCATE",
    "DECLARE",
    "DELETE",
    "DENY",
    "DROP",
    "EXEC",
    "EXECUTE",
    "EXPLAIN",
    "FETCH",
    "FROM",
    "GO",
    "GRANT",
    "GROUP",
    "IF",
    "INNER",
    "INSERT",
    "JOIN",
    "KILL",
    "LEFT",
    "MERGE",
    "OPEN",
    "ORDER",
    "PRINT",
    "RAISERROR",
    "RESTORE",
    "RETURN",
    "REVOKE",
    "ROLLBACK",
    "SAVE",
    "SELECT",
    "SET",
    "THROW",
    "TRUNCATE",
    "UNION",
    "UPDATE",
    "USE",
    "VALUES",
    "WAITFOR",
    "WHERE",
    "WHILE",
    "WITH",
];

/// Enough to know what it is, however long the text is.
const LOOKED_AT: usize = 64 * 1024;
/// Complete words that make it clear that a text is not a query.
const CLEAR: usize = 3;

impl Kind {
    pub const ALL: [Self; 4] = [Self::Sql, Self::MongoDb, Self::Json, Self::Text];

    /// The language of a tab that can run, or `None` for the others.
    pub fn language(self) -> Option<QueryLanguage> {
        match self {
            Self::Sql => Some(QueryLanguage::Sql),
            Self::MongoDb => Some(QueryLanguage::MongoDb),
            Self::Json | Self::Text => None,
        }
    }

    pub fn is_query(self) -> bool {
        self.language().is_some()
    }

    /// The queries of this database.
    pub fn of_database(kind: DatabaseKind) -> Self {
        match kind {
            DatabaseKind::MongoDb => Self::MongoDb,
            _ => Self::Sql,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sql => "SQL",
            Self::MongoDb => "MongoDB",
            Self::Json => "JSON",
            Self::Text => "Plain Text",
        }
    }

    /// The name of a tab without a file, before its number.
    pub fn untitled(self) -> &'static str {
        match self {
            Self::Sql | Self::MongoDb => "Query",
            Self::Json => "JSON",
            Self::Text => "Text",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Sql => "sql",
            // As the MongoDB shell reads it.
            Self::MongoDb => "js",
            Self::Json => "json",
            Self::Text => "txt",
        }
    }

    /// `None` if the extension says nothing about the contents.
    pub fn of_file(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "sql" => Some(Self::Sql),
            "js" | "mongodb" => Some(Self::MongoDb),
            "json" => Some(Self::Json),
            "txt" | "csv" | "tsv" | "xml" | "md" | "log" | "yaml" | "yml" | "toml" | "ini" => {
                Some(Self::Text)
            }
            _ => None,
        }
    }

    /// What this text is, or `None` if that is not clear yet. A query that is
    /// being written must not be taken for something else, so doubt is `None`.
    pub fn of_text(text: &str) -> Option<Self> {
        let start = text.trim_start();
        if start.starts_with(['{', '[']) {
            return json::check(text).is_ok().then_some(Self::Json);
        }
        let query = without_shell_comments(start);
        if query.starts_with("db.") || query.starts_with("db[") {
            return Some(Self::MongoDb);
        }
        // Only comments of a kind that SQL does not have, so far.
        if query.is_empty() || query == "db" {
            return None;
        }
        let start = if start.starts_with("//") {
            query
        } else {
            start
        };
        let mut end = start.len().min(LOOKED_AT);
        while !start.is_char_boundary(end) {
            end -= 1;
        }
        let text = without_comments(&start[..end]);
        // A statement further down can have something unfinished above it.
        let is_query = text.lines().any(|line| {
            let line = line.trim_start_matches(|c: char| c.is_whitespace() || ";(".contains(c));
            let word = line
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next();
            word.is_some_and(is_statement)
        });
        if is_query {
            return Some(Self::Sql);
        }
        let first = text.split_whitespace().next()?;
        let procedure = first.contains(['.', '_', '[', '"']) || text.contains('@');
        let words = text.split_whitespace().count();
        // The last word may still be growing.
        let complete = match text.ends_with(char::is_whitespace) {
            true => words,
            false => words - 1,
        };
        (!procedure && complete >= CLEAR).then_some(Self::Text)
    }
}

fn is_statement(word: &str) -> bool {
    STATEMENTS
        .iter()
        .any(|statement| statement.eq_ignore_ascii_case(word))
}

/// What follows the comments at the start of a query for MongoDB.
fn without_shell_comments(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        let close = match text.get(..2) {
            Some("//") => "\n",
            Some("/*") => "*/",
            _ => return text,
        };
        match text.find(close) {
            Some(end) => text = &text[end + close.len()..],
            None => return "",
        }
    }
}

/// Good enough to find the first word. Text in quotes is not looked for.
fn without_comments(mut text: &str) -> String {
    let mut rest = String::new();
    loop {
        let line = text.find("--");
        let block = text.find("/*");
        let (start, close) = match (line, block) {
            (Some(line), Some(block)) if line < block => (line, "\n"),
            (_, Some(block)) => (block, "*/"),
            (Some(line), None) => (line, "\n"),
            (None, None) => {
                rest.push_str(text);
                return rest;
            }
        };
        rest.push_str(&text[..start]);
        rest.push('\n');
        let Some(end) = text[start..].find(close) else {
            return rest;
        };
        text = &text[start + end + close.len()..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_a_text_is() {
        for sql in [
            "SELECT 1",
            "  select * from a",
            ";WITH a AS (SELECT 1) SELECT * FROM a",
            "(SELECT 1) UNION (SELECT 2)",
            "-- the orders of this month\nSELECT 1",
            "/* { \"a\": 1 } */ exec dbo.sales 1, 2, 3",
            "FROM orders o JOIN customers c ON 1 = 1",
            "half a line here\nSELECT TOP 5 * FROM a",
            "DECLARE @json nvarchar(max) = N'{\"a\": 1}'",
        ] {
            assert_eq!(Kind::of_text(sql), Some(Kind::Sql), "{sql}");
        }
        for query in [
            "db.users.find()",
            " db['users'].find({ select: 1 })",
            "// the users of this year\n/* and more */\ndb.getCollection(\"a\").countDocuments()",
        ] {
            assert_eq!(Kind::of_text(query), Some(Kind::MongoDb), "{query}");
        }
        for json in ["{}", " [1, 2]\n", "{\"select\": \"SELECT 1\"}"] {
            assert_eq!(Kind::of_text(json), Some(Kind::Json), "{json}");
        }
        for text in [
            "Toplantı notları: yarın saat ondadır",
            "rastgele yazılar yazdım buraya",
            "- milk\n- eggs and bread\n",
            "id,name\n1,a\n2,b\n3,c\n",
        ] {
            assert_eq!(Kind::of_text(text), Some(Kind::Text), "{text}");
        }
    }

    #[test]
    fn waits_while_it_is_not_clear() {
        for text in [
            "",
            " \n",
            "{\"a\": ",
            "[Order Details]",
            "-- a comment of many words, nothing else",
            "/* open comment with many words",
            "// a comment of many words, nothing else",
            "db",
            "dbo.sales 1, 2, 3, 4",
            "sp_help N'orders' , 1 , 2",
            "sales @year = 2026, @month = 12",
            "5",
            "\"text\"",
        ] {
            assert_eq!(Kind::of_text(text), None, "{text}");
        }
    }

    /// The Run button must not disappear while a query is typed.
    #[test]
    fn a_query_is_never_anything_else_while_it_is_typed() {
        for query in [
            "SELECT TOP 5 [Order Id], N'text' FROM dbo.Orders o WHERE o.id > 5",
            "WITH totals AS (SELECT 1 AS a) SELECT * FROM totals",
            "-- some words about it\nUPDATE orders SET a = 1 WHERE id = 2",
            "INSERT INTO a VALUES (1, 2, 3)",
            "// all of the users there are\ndb.users.find({ name: 'a b c' }).sort({ a: 1 })",
        ] {
            for (end, _) in query.char_indices() {
                let kind = Kind::of_text(&query[..end]);
                assert!(kind.is_none_or(Kind::is_query), "{}", &query[..end]);
            }
        }
    }

    #[test]
    fn extensions_decide_for_files() {
        let kind = |name: &str| Kind::of_file(Path::new(name));
        assert_eq!(kind("a.SQL"), Some(Kind::Sql));
        assert_eq!(kind("a.sql.json"), Some(Kind::Json));
        assert_eq!(kind("a.mongodb.js"), Some(Kind::MongoDb));
        assert_eq!(kind("a.md"), Some(Kind::Text));
        assert_eq!(kind("a.2024"), None);
        assert_eq!(kind("notes"), None);
    }
}
