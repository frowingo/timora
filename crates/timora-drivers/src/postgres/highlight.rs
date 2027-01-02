//! Colours for the SQL of PostgreSQL. Like those for T-SQL it looks at words and not
//! at statements. See `docs/decisions/0009-highlighting.md`.

use std::ops::Range;

use timora_core::{Highlighter, LineState, TokenKind};

use crate::sql::complete;

use super::scanner::{HASH_BITS, Piece, State};

pub(super) struct PostgreSql;

impl Highlighter for PostgreSql {
    fn after_line(&self, line: &str, start: LineState) -> LineState {
        encode(decode(start).after(line))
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
                // `o.date` and `public.count` are names.
                Piece::Word if after_dot => None,
                Piece::Word => word(text, rest.trim_start().starts_with('(')),
            };
            after_dot = text == "." || after_dot && piece == Piece::Comment;
            if let Some(kind) = kind {
                found(range, kind);
            }
        });
    }
}

/// A name as a query has to write it.
pub(super) fn quoted(name: &str) -> String {
    let is_plain = |character: char| {
        // Without quotes the server changes capitals to small letters.
        character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
    };
    complete::quoted(name, is_plain, &[KEYWORDS, TYPES], ('"', '"'))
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

/// Numbers below this one have a meaning of their own, or are the depth of a comment.
const DOLLAR: u64 = 1 << HASH_BITS;

fn encode(state: State) -> LineState {
    LineState(match state {
        State::Code => 0,
        State::Text { escapes: false } => 1,
        State::Text { escapes: true } => 2,
        State::Name => 3,
        State::Comment(depth) => 3 + u64::from(depth),
        State::Dollar(tag) => DOLLAR + tag,
    })
}

fn decode(state: LineState) -> State {
    match state.0 {
        0 => State::Code,
        1 => State::Text { escapes: false },
        2 => State::Text { escapes: true },
        3 => State::Name,
        tag if tag >= DOLLAR => State::Dollar(tag - DOLLAR),
        depth => State::Comment(u32::try_from(depth - 3).unwrap_or(u32::MAX)),
    }
}

/// The reserved words, and others that are rarely names. Sorted, like the lists
/// below.
#[rustfmt::skip]
const KEYWORDS: &[&str] = &[
    "ADD", "AFTER", "ALL", "ALTER", "ALWAYS", "ANALYSE", "ANALYZE", "AND", "ANY", "ARRAY",
    "AS", "ASC", "ASYMMETRIC", "ATOMIC", "ATTACH", "AUTHORIZATION", "BEFORE", "BEGIN",
    "BETWEEN", "BINARY", "BOTH", "BY", "CALL", "CASCADE", "CASE", "CAST", "CHECK", "CLOSE",
    "CLUSTER", "COLLATE", "COLLATION", "COLUMN", "COMMENT", "COMMIT", "COMMITTED",
    "CONCURRENTLY", "CONFLICT", "CONSTRAINT", "COPY", "CREATE", "CROSS", "CUBE",
    "CURRENT_CATALOG", "CURRENT_DATE", "CURRENT_ROLE", "CURRENT_SCHEMA", "CURRENT_TIME",
    "CURRENT_TIMESTAMP", "CURRENT_USER", "CURSOR", "DATABASE", "DEALLOCATE", "DECLARE",
    "DEFAULT", "DEFERRABLE", "DEFERRED", "DELETE", "DESC", "DETACH", "DISABLE", "DISCARD",
    "DISTINCT", "DO", "DOMAIN", "DROP", "EACH", "ELSE", "ENABLE", "END", "ENUM", "ESCAPE",
    "EXCEPT", "EXCLUDE", "EXECUTE", "EXISTS", "EXPLAIN", "EXTENSION", "EXTERNAL", "FALSE",
    "FETCH", "FILTER", "FOLLOWING", "FOR", "FOREIGN", "FREEZE", "FROM", "FULL", "FUNCTION",
    "GENERATED", "GRANT", "GROUP", "GROUPING", "HAVING", "IDENTITY", "IF", "ILIKE",
    "IMMEDIATE", "IMMUTABLE", "IN", "INCLUDE", "INDEX", "INHERITS", "INITIALLY", "INNER",
    "INSERT", "INSTEAD", "INTERSECT", "INTO", "IS", "ISNULL", "ISOLATION", "JOIN", "KEY",
    "LANGUAGE", "LATERAL", "LEADING", "LEFT", "LIKE", "LIMIT", "LISTEN", "LOCALTIME",
    "LOCALTIMESTAMP", "LOCK", "MATCHED", "MATERIALIZED", "MERGE", "NATURAL", "NEXT", "NOT",
    "NOTHING", "NOTIFY", "NOTNULL", "NOWAIT", "NULL", "NULLS", "OF", "OFFSET", "ON", "ONLY",
    "OR", "ORDER", "OUTER", "OVER", "OVERLAPS", "OWNER", "PARTITION", "PLACING", "POLICY",
    "PRECEDING", "PREPARE", "PRIMARY", "PROCEDURE", "RANGE", "RECURSIVE", "REFERENCES",
    "REFRESH", "REINDEX", "RELEASE", "RENAME", "REPEATABLE", "REPLACE", "RESET", "RESTRICT",
    "RETURNING", "RETURNS", "REVOKE", "RIGHT", "ROLE", "ROLLBACK", "ROLLUP", "ROW", "ROWS",
    "RULE", "SAVEPOINT", "SCHEMA", "SECURITY", "SELECT", "SEQUENCE", "SERIALIZABLE",
    "SESSION_USER", "SET", "SETOF", "SETS", "SHOW", "SIMILAR", "SOME", "STABLE", "START",
    "STATISTICS", "STORED", "SYMMETRIC", "SYSTEM_USER", "TABLE", "TABLESAMPLE",
    "TABLESPACE", "TEMP", "TEMPORARY", "THEN", "TIES", "TO", "TRAILING", "TRANSACTION",
    "TRIGGER", "TRUE", "TRUNCATE", "TYPE", "UNBOUNDED", "UNION", "UNIQUE", "UNLISTEN",
    "UNLOGGED", "UPDATE", "USER", "USING", "VACUUM", "VALUES", "VARIADIC", "VERBOSE",
    "VIEW", "VOLATILE", "WHEN", "WHERE", "WINDOW", "WITH", "WITHIN", "WITHOUT",
];

/// Words for types.
#[rustfmt::skip]
const TYPES: &[&str] = &[
    "BIGINT", "BIGSERIAL", "BIT", "BOOL", "BOOLEAN", "BOX", "BPCHAR", "BYTEA", "CHAR",
    "CHARACTER", "CIDR", "CIRCLE", "CITEXT", "DATE", "DATERANGE", "DEC", "DECIMAL",
    "DOUBLE", "FLOAT", "FLOAT4", "FLOAT8", "INET", "INT", "INT2", "INT4", "INT4RANGE",
    "INT8", "INT8RANGE", "INTEGER", "INTERVAL", "JSON", "JSONB", "JSONPATH", "LINE", "LSEG",
    "MACADDR", "MACADDR8", "MONEY", "NUMERIC", "NUMRANGE", "OID", "PATH", "POINT",
    "POLYGON", "PRECISION", "REAL", "RECORD", "REGCLASS", "REGPROC", "REGTYPE", "SERIAL",
    "SMALLINT", "SMALLSERIAL", "TEXT", "TIME", "TIMESTAMP", "TIMESTAMPTZ", "TIMETZ",
    "TSQUERY", "TSRANGE", "TSTZRANGE", "TSVECTOR", "UUID", "VARCHAR", "VARYING", "XML",
];

/// Coloured only in front of a bracket.
#[rustfmt::skip]
const FUNCTIONS: &[&str] = &[
    "ABS", "AGE", "ARRAY_AGG", "ARRAY_APPEND", "ARRAY_CAT", "ARRAY_LENGTH", "ARRAY_LOWER",
    "ARRAY_POSITION", "ARRAY_REMOVE", "ARRAY_REPLACE", "ARRAY_TO_STRING", "ARRAY_UPPER",
    "ASCII", "AVG", "BIT_AND", "BIT_LENGTH", "BIT_OR", "BOOL_AND", "BOOL_OR", "BTRIM",
    "CARDINALITY", "CEIL", "CEILING", "CHARACTER_LENGTH", "CHAR_LENGTH", "CHR",
    "CLOCK_TIMESTAMP", "COALESCE", "CONCAT", "CONCAT_WS", "CORR", "COUNT", "CUME_DIST",
    "CURRENT_DATABASE", "CURRENT_SETTING", "CURRVAL", "DATE_BIN", "DATE_PART", "DATE_TRUNC",
    "DECODE", "DENSE_RANK", "DIV", "ENCODE", "EVERY", "EXP", "EXTRACT", "FIRST_VALUE",
    "FLOOR", "FORMAT", "FORMAT_TYPE", "GENERATE_SERIES", "GENERATE_SUBSCRIPTS",
    "GEN_RANDOM_UUID", "GREATEST", "GROUPING", "HAS_TABLE_PRIVILEGE", "INITCAP", "ISFINITE",
    "JSONB_AGG", "JSONB_ARRAY_ELEMENTS", "JSONB_ARRAY_ELEMENTS_TEXT", "JSONB_ARRAY_LENGTH",
    "JSONB_BUILD_ARRAY", "JSONB_BUILD_OBJECT", "JSONB_EACH", "JSONB_EACH_TEXT",
    "JSONB_OBJECT_AGG", "JSONB_OBJECT_KEYS", "JSONB_PATH_QUERY", "JSONB_PRETTY",
    "JSONB_SET", "JSONB_TYPEOF", "JSON_AGG", "JSON_ARRAY_ELEMENTS", "JSON_ARRAY_LENGTH",
    "JSON_BUILD_ARRAY", "JSON_BUILD_OBJECT", "JSON_EACH", "JSON_EACH_TEXT",
    "JSON_OBJECT_AGG", "JSON_OBJECT_KEYS", "JSON_TYPEOF", "LAG", "LASTVAL", "LAST_VALUE",
    "LEAD", "LEAST", "LEFT", "LENGTH", "LN", "LOG", "LOG10", "LOWER", "LPAD", "LTRIM",
    "MAKE_DATE", "MAKE_INTERVAL", "MAKE_TIMESTAMP", "MAX", "MD5", "MIN", "MOD", "MODE",
    "NEXTVAL", "NOW", "NTH_VALUE", "NTILE", "NULLIF", "NUM_NONNULLS", "NUM_NULLS",
    "OBJ_DESCRIPTION", "OCTET_LENGTH", "OVERLAY", "PERCENTILE_CONT", "PERCENTILE_DISC",
    "PERCENT_RANK", "PG_ADVISORY_LOCK", "PG_BACKEND_PID", "PG_CANCEL_BACKEND",
    "PG_COLUMN_SIZE", "PG_DATABASE_SIZE", "PG_GET_CONSTRAINTDEF", "PG_GET_FUNCTIONDEF",
    "PG_GET_INDEXDEF", "PG_GET_VIEWDEF", "PG_INDEXES_SIZE", "PG_NOTIFY", "PG_RELATION_SIZE",
    "PG_SIZE_PRETTY", "PG_SLEEP", "PG_TABLE_SIZE", "PG_TERMINATE_BACKEND",
    "PG_TOTAL_RELATION_SIZE", "PG_TYPEOF", "POSITION", "POWER", "QUOTE_IDENT",
    "QUOTE_LITERAL", "RANDOM", "RANK", "REGEXP_COUNT", "REGEXP_MATCH", "REGEXP_MATCHES",
    "REGEXP_REPLACE", "REGEXP_SPLIT_TO_ARRAY", "REGEXP_SPLIT_TO_TABLE", "REPEAT", "REVERSE",
    "RIGHT", "ROUND", "ROW_NUMBER", "ROW_TO_JSON", "RPAD", "RTRIM", "SETVAL", "SET_CONFIG",
    "SIGN", "SPLIT_PART", "SQRT", "STARTS_WITH", "STATEMENT_TIMESTAMP", "STDDEV",
    "STDDEV_POP", "STDDEV_SAMP", "STRING_AGG", "STRING_TO_ARRAY", "STRING_TO_TABLE",
    "STRPOS", "SUBSTR", "SUBSTRING", "SUM", "TO_CHAR", "TO_DATE", "TO_JSON", "TO_JSONB",
    "TO_NUMBER", "TO_TIMESTAMP", "TO_TSQUERY", "TO_TSVECTOR", "TRANSLATE", "TRIM", "TRUNC",
    "UNNEST", "UPPER", "VARIANCE", "VAR_POP", "VAR_SAMP", "VERSION", "WIDTH_BUCKET",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The coloured parts of a script, as `kind:text`.
    fn colours(script: &str) -> Vec<String> {
        let mut state = LineState::default();
        let mut parts = Vec::new();
        for line in script.lines() {
            PostgreSql.tokens(line, state, &mut |range, kind| {
                let kind = match kind {
                    TokenKind::Keyword => "key",
                    TokenKind::Type => "type",
                    TokenKind::Function => "call",
                    TokenKind::Variable => "var",
                    TokenKind::Text => "text",
                    TokenKind::Number => "num",
                    TokenKind::Comment => "note",
                };
                parts.push(format!("{kind}:{}", &line[range]));
            });
            state = PostgreSql.after_line(line, state);
        }
        parts
    }

    #[test]
    fn the_lists_can_be_searched() {
        for list in [KEYWORDS, TYPES, FUNCTIONS] {
            assert!(list.is_sorted_by(|a, b| a < b));
            assert!(list.iter().all(|word| *word == word.to_ascii_uppercase()));
        }
    }

    #[test]
    fn a_statement_has_its_colours() {
        assert_eq!(
            colours("select count(*), o.date, $1::int4 FROM \"from\" o LIMIT 5 -- why"),
            [
                "key:select",
                "call:count",
                "var:$1",
                "type:int4",
                "key:FROM",
                "key:LIMIT",
                "num:5",
                "note:-- why",
            ]
        );
    }

    #[test]
    fn text_and_comments_continue_on_the_next_line() {
        assert_eq!(
            colours("DO $f$\nSELECT $$\n$f$ SELECT E'\\\n\\' FROM' FROM /* a /* b */\n*/ FROM"),
            [
                "key:DO",
                "text:$f$",
                "text:SELECT $$",
                "text:$f$",
                "key:SELECT",
                "text:E'\\",
                "text:\\' FROM'",
                "key:FROM",
                "note:/* a /* b */",
                "note:*/",
                "key:FROM",
            ]
        );
    }

    #[test]
    fn any_text_can_be_coloured() {
        let signs = [
            "'", "\"", "$", "$a$", "/*", "*/", "--", "E", "é", "€", "\\", ".", "1", " ",
        ];
        for a in signs {
            for b in signs {
                for c in signs {
                    let line = format!("{a}{b}{c}{a}");
                    let states = (0..5).chain([encode(State::Text { escapes: true }).0, DOLLAR]);
                    for start in states {
                        assert_eq!(encode(decode(LineState(start))), LineState(start));
                        let mut end = 0;
                        PostgreSql.tokens(&line, LineState(start), &mut |range, _| {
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
