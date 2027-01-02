//! Colours for the SQL of SQLite. It looks at words and not at statements. See
//! `docs/decisions/0009-highlighting.md`.

use std::ops::Range;

use timora_core::{Highlighter, LineState, TokenKind};

use crate::sql::complete;

use super::scanner::{Piece, State};

pub(super) struct SqliteSql;

impl Highlighter for SqliteSql {
    fn after_line(&self, line: &str, start: LineState) -> LineState {
        encode(decode(start).scan(line, |_, _| {}))
    }

    fn tokens(&self, line: &str, start: LineState, found: &mut dyn FnMut(Range<usize>, TokenKind)) {
        let mut after_dot = false;
        decode(start).scan(line, |piece, range| {
            let text = line.get(range.clone()).unwrap_or_default();
            let rest = line.get(range.end..).unwrap_or_default();
            let kind = match piece {
                Piece::Text => Some(TokenKind::Text),
                Piece::Comment => Some(TokenKind::Comment),
                Piece::Number => Some(TokenKind::Number),
                Piece::Parameter => Some(TokenKind::Variable),
                Piece::Name | Piece::Sign => None,
                // `o.date` is a name.
                Piece::Word if after_dot => None,
                Piece::Word => word(text, rest.trim_start().starts_with('(')),
            };
            after_dot = text == ".";
            if let Some(kind) = kind {
                found(range, kind);
            }
        });
    }
}

/// A name as a query has to write it.
pub(super) fn quoted(name: &str) -> String {
    let is_plain = |character: char| character.is_ascii_alphanumeric() || character == '_';
    complete::quoted(name, is_plain, &[KEYWORDS, TYPES], ('"', '"'))
}

fn word(text: &str, opens_bracket: bool) -> Option<TokenKind> {
    let upper = text.to_ascii_uppercase();
    let is_in = |list: &[&str]| list.binary_search(&upper.as_str()).is_ok();
    // `REPLACE` is in both lists.
    if opens_bracket && is_in(FUNCTIONS) {
        Some(TokenKind::Function)
    } else if is_in(KEYWORDS) {
        Some(TokenKind::Keyword)
    } else if is_in(TYPES) {
        Some(TokenKind::Type)
    } else {
        None
    }
}

fn encode(state: State) -> LineState {
    LineState(match state {
        State::Code => 0,
        State::Comment => 1,
        State::Quoted(end) => end.into(),
    })
}

fn decode(state: LineState) -> State {
    match u8::try_from(state.0) {
        Ok(end @ (b'\'' | b'"' | b'`' | b']')) => State::Quoted(end),
        Ok(1) => State::Comment,
        _ => State::Code,
    }
}

/// The words of the language that are rarely names. Sorted, like the lists below.
#[rustfmt::skip]
const KEYWORDS: &[&str] = &[
    "ABORT", "ACTION", "ADD", "AFTER", "ALL", "ALTER", "ALWAYS", "ANALYZE", "AND", "AS", "ASC",
    "ATTACH", "AUTOINCREMENT", "BEFORE", "BEGIN", "BETWEEN", "BY", "CASCADE", "CASE", "CAST",
    "CHECK", "COLLATE", "COLUMN", "COMMIT", "CONFLICT", "CONSTRAINT", "CREATE", "CROSS",
    "CURRENT", "CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP", "DATABASE", "DEFAULT",
    "DEFERRABLE", "DEFERRED", "DELETE", "DESC", "DETACH", "DISTINCT", "DO", "DROP", "EACH",
    "ELSE", "END", "ESCAPE", "EXCEPT", "EXCLUDE", "EXCLUSIVE", "EXISTS", "EXPLAIN", "FAIL",
    "FILTER", "FIRST", "FOLLOWING", "FOR", "FOREIGN", "FROM", "FULL", "GENERATED", "GLOB",
    "GROUP", "GROUPS", "HAVING", "IF", "IGNORE", "IMMEDIATE", "IN", "INDEX", "INDEXED",
    "INITIALLY", "INNER", "INSERT", "INSTEAD", "INTERSECT", "INTO", "IS", "ISNULL", "JOIN",
    "KEY", "LAST", "LEFT", "LIKE", "LIMIT", "MATCH", "MATERIALIZED", "NATURAL", "NO", "NOT",
    "NOTHING", "NOTNULL", "NULL", "NULLS", "OF", "OFFSET", "ON", "OR", "ORDER", "OTHERS",
    "OUTER", "OVER", "PARTITION", "PLAN", "PRAGMA", "PRECEDING", "PRIMARY", "QUERY", "RAISE",
    "RANGE", "RECURSIVE", "REFERENCES", "REGEXP", "REINDEX", "RELEASE", "RENAME", "REPLACE",
    "RESTRICT", "RETURNING", "RIGHT", "ROLLBACK", "ROW", "ROWS", "SAVEPOINT", "SELECT", "SET",
    "STORED", "STRICT", "TABLE", "TEMP", "TEMPORARY", "THEN", "TIES", "TO", "TRANSACTION",
    "TRIGGER", "UNBOUNDED", "UNION", "UNIQUE", "UPDATE", "USING", "VACUUM", "VALUES", "VIEW",
    "VIRTUAL", "WHEN", "WHERE", "WINDOW", "WITH", "WITHOUT",
];

/// Words that are common as types. SQLite takes any.
#[rustfmt::skip]
const TYPES: &[&str] = &[
    "ANY", "BIGINT", "BLOB", "BOOLEAN", "CHAR", "CHARACTER", "CLOB", "DATE", "DATETIME",
    "DECIMAL", "DOUBLE", "FLOAT", "INT", "INTEGER", "NCHAR", "NUMERIC", "NVARCHAR", "REAL",
    "SMALLINT", "TEXT", "TIME", "TIMESTAMP", "TINYINT", "VARCHAR",
];

/// Coloured only in front of a bracket.
#[rustfmt::skip]
const FUNCTIONS: &[&str] = &[
    "ABS", "AVG", "CAST", "CEIL", "CEILING", "CHANGES", "CHAR", "COALESCE", "CONCAT",
    "CONCAT_WS", "COUNT", "CUME_DIST", "DATE", "DATETIME", "DENSE_RANK", "EXP", "FIRST_VALUE",
    "FLOOR", "FORMAT", "GLOB", "GROUP_CONCAT", "HEX", "IFNULL", "IIF", "INSTR", "JSON", "JSONB",
    "JSON_ARRAY", "JSON_ARRAY_LENGTH", "JSON_EACH", "JSON_EXTRACT", "JSON_GROUP_ARRAY",
    "JSON_GROUP_OBJECT", "JSON_INSERT", "JSON_OBJECT", "JSON_PATCH", "JSON_QUOTE",
    "JSON_REMOVE", "JSON_REPLACE", "JSON_SET", "JSON_TREE", "JSON_TYPE", "JSON_VALID",
    "JULIANDAY", "LAG", "LAST_INSERT_ROWID", "LAST_VALUE", "LEAD", "LENGTH", "LIKE",
    "LIKELIHOOD", "LIKELY", "LN", "LOG", "LOG10", "LOG2", "LOWER", "LTRIM", "MAX", "MIN", "MOD",
    "NTH_VALUE", "NTILE", "NULLIF", "OCTET_LENGTH", "PERCENT_RANK", "POW", "POWER", "PRINTF",
    "QUOTE", "RANDOM", "RANDOMBLOB", "RANK", "REPLACE", "ROUND", "ROW_NUMBER", "RTRIM", "SIGN",
    "SOUNDEX", "SQLITE_VERSION", "SQRT", "STRFTIME", "STRING_AGG", "SUBSTR", "SUBSTRING", "SUM",
    "TIME", "TIMEDIFF", "TOTAL", "TOTAL_CHANGES", "TRIM", "TRUNC", "TYPEOF", "UNHEX", "UNICODE",
    "UNISTR", "UNIXEPOCH", "UNLIKELY", "UPPER", "ZEROBLOB",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The coloured parts of a script, as `kind:text`.
    fn colours(script: &str) -> Vec<String> {
        let mut state = LineState::default();
        let mut parts = Vec::new();
        for line in script.lines() {
            SqliteSql.tokens(line, state, &mut |range, kind| {
                parts.push(format!("{kind:?}:{}", &line[range]));
            });
            state = SqliteSql.after_line(line, state);
        }
        parts
    }

    #[test]
    fn the_lists_can_be_searched() {
        for list in [KEYWORDS, TYPES, FUNCTIONS] {
            assert!(list.is_sorted_by(|a, b| a < b));
        }
    }

    #[test]
    fn words_text_and_names_are_told_apart() {
        assert_eq!(
            colours(
                "SELECT count(*), o.date, [from], `to`, \"by\" FROM müşteri o\n\
                 WHERE a = 'it''s' AND b = x'00' AND c = :id LIMIT 5 -- SELECT"
            ),
            [
                "Keyword:SELECT",
                "Function:count",
                "Keyword:FROM",
                "Keyword:WHERE",
                "Text:'it'",
                "Text:'s'",
                "Keyword:AND",
                "Text:x'00'",
                "Keyword:AND",
                "Variable::id",
                "Keyword:LIMIT",
                "Number:5",
                "Comment:-- SELECT",
            ]
        );
    }

    #[test]
    fn text_names_and_comments_continue_on_the_next_line() {
        assert_eq!(
            colours(
                "/* a /* b\nFROM */ SELECT [a\nFROM] FROM 'b\nFROM' integer `a\nFROM` \"b\nFROM\" AS"
            ),
            [
                "Comment:/* a /* b",
                "Comment:FROM */",
                "Keyword:SELECT",
                "Keyword:FROM",
                "Text:'b",
                "Text:FROM'",
                "Type:integer",
                "Keyword:AS",
            ]
        );
    }

    #[test]
    fn any_text_can_be_coloured() {
        let signs = [
            "'", "\"", "[", "]", "/*", "*/", "--", "x", "é", "€", "?", ":", "1", " ",
        ];
        for a in signs {
            for b in signs {
                for c in signs {
                    let line = format!("{a}{b}{c}{a}");
                    for start in [0, 1, 39, 93] {
                        let mut end = 0;
                        SqliteSql.tokens(&line, LineState(start), &mut |range, _| {
                            assert!(range.start >= end && range.end > range.start, "{line}");
                            assert!(line.get(range.clone()).is_some(), "{line}");
                            end = range.end;
                        });
                    }
                }
            }
        }
    }
}
