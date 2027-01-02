//! Colours for the SQL of MySQL. It looks at words and not at statements. See
//! `docs/decisions/0009-highlighting.md`.

use std::ops::Range;

use timora_core::{Highlighter, LineState, TokenKind};

use crate::sql::complete;

use super::scanner::{Piece, State};

pub(super) struct MySqlSql;

impl Highlighter for MySqlSql {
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
                Piece::Variable => Some(TokenKind::Variable),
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
    complete::quoted(name, is_plain, &[KEYWORDS, TYPES], ('`', '`'))
}

fn word(text: &str, opens_bracket: bool) -> Option<TokenKind> {
    let upper = text.to_ascii_uppercase();
    let is_in = |list: &[&str]| list.binary_search(&upper.as_str()).is_ok();
    // `LEFT` is in both lists.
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
        Ok(end @ (b'\'' | b'"' | b'`')) => State::Quoted(end),
        Ok(1) => State::Comment,
        _ => State::Code,
    }
}

/// The words of the language that are rarely names. Sorted, like the lists below.
#[rustfmt::skip]
const KEYWORDS: &[&str] = &[
    "ADD", "AFTER", "ALGORITHM", "ALL", "ALTER", "ALWAYS", "ANALYZE", "AND", "AS", "ASC",
    "BEFORE", "BEGIN", "BETWEEN", "BY", "CALL", "CASCADE", "CASE", "CHANGE", "CHARACTER",
    "CHARSET", "CHECK", "COLLATE", "COLUMN", "COMMENT", "COMMIT", "CONSTRAINT", "CONTINUE",
    "CREATE", "CROSS", "CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP", "CURRENT_USER",
    "CURSOR", "DATABASE", "DATABASES", "DECLARE", "DEFAULT", "DEFINER", "DELETE", "DELIMITER",
    "DESC", "DESCRIBE", "DETERMINISTIC", "DISTINCT", "DIV", "DO", "DROP", "DUPLICATE", "EACH",
    "ELSE", "ELSEIF", "END", "ENGINE", "ESCAPE", "EVENT", "EVERY", "EXCEPT", "EXECUTE", "EXISTS",
    "EXIT", "EXPLAIN", "FALSE", "FETCH", "FOLLOWING", "FOR", "FORCE", "FOREIGN", "FROM",
    "FULLTEXT", "FUNCTION", "GENERATED", "GRANT", "GROUP", "HANDLER", "HAVING", "IF", "IGNORE",
    "IN", "INDEX", "INNER", "INOUT", "INSERT", "INTERSECT", "INTERVAL", "INTO", "INVOKER", "IS",
    "ITERATE", "JOIN", "KEY", "KEYS", "KILL", "LATERAL", "LEAVE", "LEFT", "LIKE", "LIMIT", "LOAD",
    "LOCK", "LOOP", "MODIFIES", "MODIFY", "NATURAL", "NOT", "NULL", "OFFSET", "ON", "OPTIMIZE",
    "OR", "ORDER", "OUT", "OUTER", "OUTFILE", "OVER", "PARTITION", "PRECEDING", "PREPARE",
    "PRIMARY", "PROCEDURE", "RANGE", "READS", "RECURSIVE", "REFERENCES", "REGEXP", "RENAME",
    "REPEAT", "REPLACE", "RESTRICT", "RETURN", "RETURNS", "REVOKE", "RIGHT", "RLIKE", "ROLLBACK",
    "ROW", "ROWS", "SAVEPOINT", "SCHEMA", "SELECT", "SEPARATOR", "SET", "SHOW", "SIGNAL",
    "SPATIAL", "SQL", "SQLSTATE", "START", "STORED", "STRAIGHT_JOIN", "TABLE", "TABLES",
    "TEMPORARY", "THEN", "TO", "TRANSACTION", "TRIGGER", "TRUE", "TRUNCATE", "UNBOUNDED", "UNION",
    "UNIQUE", "UNLOCK", "UNSIGNED", "UNTIL", "UPDATE", "USE", "USING", "VALUES", "VIEW",
    "VIRTUAL", "WHEN", "WHERE", "WHILE", "WINDOW", "WITH", "XOR", "ZEROFILL",
];

#[rustfmt::skip]
const TYPES: &[&str] = &[
    "BIGINT", "BINARY", "BIT", "BLOB", "BOOL", "BOOLEAN", "CHAR", "DATE", "DATETIME", "DEC",
    "DECIMAL", "DOUBLE", "ENUM", "FLOAT", "GEOMETRY", "INT", "INTEGER", "JSON", "LONGBLOB",
    "LONGTEXT", "MEDIUMBLOB", "MEDIUMINT", "MEDIUMTEXT", "NUMERIC", "POINT", "REAL", "SERIAL",
    "SMALLINT", "TEXT", "TIME", "TIMESTAMP", "TINYBLOB", "TINYINT", "TINYTEXT", "VARBINARY",
    "VARCHAR", "YEAR",
];

/// Coloured only in front of a bracket.
#[rustfmt::skip]
const FUNCTIONS: &[&str] = &[
    "ABS", "ANY_VALUE", "ASCII", "AVG", "BENCHMARK", "BIN", "BIN_TO_UUID", "BIT_COUNT", "CAST",
    "CEIL", "CEILING", "CHAR", "CHAR_LENGTH", "COALESCE", "CONCAT", "CONCAT_WS", "CONNECTION_ID",
    "CONV", "CONVERT", "COUNT", "CUME_DIST", "CURDATE", "CURRENT_TIMESTAMP", "CURRENT_USER",
    "CURTIME", "DATABASE", "DATE", "DATEDIFF", "DATE_ADD", "DATE_FORMAT", "DATE_SUB", "DAY",
    "DAYNAME", "DAYOFMONTH", "DAYOFWEEK", "DAYOFYEAR", "DENSE_RANK", "EXTRACT", "FIELD",
    "FIND_IN_SET", "FIRST_VALUE", "FLOOR", "FORMAT", "FOUND_ROWS", "FROM_BASE64", "FROM_UNIXTIME",
    "GET_LOCK", "GREATEST", "GROUPING", "GROUP_CONCAT", "HEX", "HOUR", "IF", "IFNULL",
    "INET_ATON", "INET_NTOA", "INSERT", "INSTR", "ISNULL", "JSON_ARRAY", "JSON_ARRAYAGG",
    "JSON_CONTAINS", "JSON_EXTRACT", "JSON_INSERT", "JSON_KEYS", "JSON_LENGTH",
    "JSON_MERGE_PATCH", "JSON_OBJECT", "JSON_OBJECTAGG", "JSON_REMOVE", "JSON_REPLACE",
    "JSON_SEARCH", "JSON_SET", "JSON_TABLE", "JSON_TYPE", "JSON_UNQUOTE", "JSON_VALID",
    "JSON_VALUE", "LAG", "LAST_DAY", "LAST_INSERT_ID", "LAST_VALUE", "LCASE", "LEAD", "LEAST",
    "LEFT", "LENGTH", "LN", "LOCATE", "LOG", "LOG10", "LOG2", "LOWER", "LPAD", "LTRIM",
    "MAKEDATE", "MAX", "MD5", "MICROSECOND", "MIN", "MINUTE", "MOD", "MONTH", "MONTHNAME", "NOW",
    "NTH_VALUE", "NTILE", "NULLIF", "OCTET_LENGTH", "PERCENT_RANK", "POW", "POWER", "QUARTER",
    "RAND", "RANK", "REGEXP_LIKE", "REGEXP_REPLACE", "REGEXP_SUBSTR", "RELEASE_LOCK", "REPEAT",
    "REPLACE", "REVERSE", "RIGHT", "ROUND", "ROW_COUNT", "ROW_NUMBER", "RPAD", "RTRIM", "SCHEMA",
    "SECOND", "SHA1", "SHA2", "SIGN", "SLEEP", "SPACE", "SQRT", "STD", "STDDEV", "STRCMP",
    "STR_TO_DATE", "SUBSTR", "SUBSTRING", "SUBSTRING_INDEX", "SUM", "SYSDATE", "TIME", "TIMEDIFF",
    "TIMESTAMP", "TIMESTAMPADD", "TIMESTAMPDIFF", "TIME_FORMAT", "TIME_TO_SEC", "TO_BASE64",
    "TO_DAYS", "TRIM", "TRUNCATE", "UCASE", "UNHEX", "UNIX_TIMESTAMP", "UPPER", "USER",
    "UTC_DATE", "UTC_TIME", "UTC_TIMESTAMP", "UUID", "UUID_SHORT", "UUID_TO_BIN", "VALUES",
    "VARIANCE", "VERSION", "WEEK", "WEEKDAY", "YEAR",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The coloured parts of a script, as `kind:text`.
    fn colours(script: &str) -> Vec<String> {
        let mut state = LineState::default();
        let mut parts = Vec::new();
        for line in script.lines() {
            MySqlSql.tokens(line, state, &mut |range, kind| {
                parts.push(format!("{kind:?}:{}", &line[range]));
            });
            state = MySqlSql.after_line(line, state);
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
                "SELECT left(a, 1), o.date, `from`, \"by\" FROM müşteri o LEFT JOIN b # AS\n\
                 WHERE a = 'it\\'s' AND b = x'00' AND c = @id LIMIT 5--1 -- SELECT"
            ),
            [
                "Keyword:SELECT",
                "Function:left",
                "Number:1",
                "Text:\"by\"",
                "Keyword:FROM",
                "Keyword:LEFT",
                "Keyword:JOIN",
                "Comment:# AS",
                "Keyword:WHERE",
                "Text:'it\\'s'",
                "Keyword:AND",
                "Text:x'00'",
                "Keyword:AND",
                "Variable:@id",
                "Keyword:LIMIT",
                "Number:5",
                "Number:1",
                "Comment:-- SELECT",
            ]
        );
    }

    #[test]
    fn text_names_and_comments_continue_on_the_next_line() {
        assert_eq!(
            colours("/* a /* b\nFROM */ SELECT 'b\\\nFROM' int `a\nFROM` \"b\nFROM\" AS"),
            [
                "Comment:/* a /* b",
                "Comment:FROM */",
                "Keyword:SELECT",
                "Text:'b\\",
                "Text:FROM'",
                "Type:int",
                "Text:\"b",
                "Text:FROM\"",
                "Keyword:AS",
            ]
        );
    }

    #[test]
    fn any_text_can_be_coloured() {
        let signs = [
            "'", "\"", "`", "\\", "/*", "*/", "--", "#", "x", "é", "€", "@", "1", " ",
        ];
        for a in signs {
            for b in signs {
                for c in signs {
                    let line = format!("{a}{b}{c}{a}");
                    for start in [0, 1, 39, 34, 96] {
                        let mut end = 0;
                        MySqlSql.tokens(&line, LineState(start), &mut |range, _| {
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
