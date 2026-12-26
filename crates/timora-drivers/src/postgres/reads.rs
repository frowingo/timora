//! Tells whether running a script a second time is certain to change nothing.
//!
//! A wrong yes could change data twice, a wrong no only asks the user. So this
//! says no to everything it does not know.

use super::{
    scanner::{Piece, State},
    statements,
};

/// Words that change something or take a lock, also inside of a `SELECT`. Some are
/// allowed as names as well, which is then a wrong no.
#[rustfmt::skip]
const NOT_READING: &[&str] = &[
    "ANALYSE", "ANALYZE", "CALL", "CREATE", "DELETE", "DO", "EXECUTE", "FETCH", "INSERT",
    "INTO", "LOCK", "MERGE", "SHARE", "TABLESAMPLE", "UPDATE",
];

/// Syntax and types that may stand before a bracket. Any other name could be a
/// function of the user.
#[rustfmt::skip]
const BEFORE_BRACKET: &[&str] = &[
    "ALL", "AND", "ANY", "ARRAY", "AS", "BETWEEN", "BIT", "BY", "CASE", "CAST", "CHAR",
    "CHARACTER", "CUBE", "DEC", "DECIMAL", "DISTINCT", "ELSE", "EXCEPT", "EXISTS", "FILTER",
    "FLOAT", "FROM", "GROUP", "HAVING", "ILIKE", "IN", "INTERSECT", "INTERVAL", "JOIN",
    "LATERAL", "LIKE", "LIMIT", "MATERIALIZED", "NOT", "NUMERIC", "OFFSET", "ON", "OR",
    "OVER", "ROLLUP", "ROW", "SELECT", "SETS", "SIMILAR", "SOME", "THEN", "TIME",
    "TIMESTAMP", "TIMESTAMPTZ", "TIMETZ", "TO", "UNION", "USING", "VALUES", "VARCHAR",
    "VARYING", "WHEN", "WHERE",
];

/// The server's own functions that change nothing.
#[rustfmt::skip]
const FUNCTIONS: &[&str] = &[
    "ABS", "AGE", "ARRAY_AGG", "ARRAY_APPEND", "ARRAY_CAT", "ARRAY_LENGTH", "ARRAY_LOWER",
    "ARRAY_POSITION", "ARRAY_REMOVE", "ARRAY_REPLACE", "ARRAY_TO_STRING", "ARRAY_UPPER",
    "ASCII", "AVG", "BIT_AND", "BIT_LENGTH", "BIT_OR", "BOOL_AND", "BOOL_OR", "BTRIM",
    "CARDINALITY", "CEIL", "CEILING", "CHARACTER_LENGTH", "CHAR_LENGTH", "CHR",
    "CLOCK_TIMESTAMP", "COALESCE", "CONCAT", "CONCAT_WS", "CORR", "COUNT", "CUME_DIST",
    "CURRENT_DATABASE", "CURRENT_SETTING", "DATE_BIN", "DATE_PART", "DATE_TRUNC", "DECODE",
    "DENSE_RANK", "DIV", "ENCODE", "EVERY", "EXP", "EXTRACT", "FIRST_VALUE", "FLOOR",
    "FORMAT", "FORMAT_TYPE", "GENERATE_SERIES", "GENERATE_SUBSCRIPTS", "GEN_RANDOM_UUID",
    "GREATEST", "GROUPING", "HAS_TABLE_PRIVILEGE", "INITCAP", "ISFINITE", "JSONB_AGG",
    "JSONB_ARRAY_ELEMENTS", "JSONB_ARRAY_ELEMENTS_TEXT", "JSONB_ARRAY_LENGTH",
    "JSONB_BUILD_ARRAY", "JSONB_BUILD_OBJECT", "JSONB_EACH", "JSONB_EACH_TEXT",
    "JSONB_OBJECT_AGG", "JSONB_OBJECT_KEYS", "JSONB_PATH_QUERY", "JSONB_PRETTY",
    "JSONB_SET", "JSONB_TYPEOF", "JSON_AGG", "JSON_ARRAY_ELEMENTS", "JSON_ARRAY_LENGTH",
    "JSON_BUILD_ARRAY", "JSON_BUILD_OBJECT", "JSON_EACH", "JSON_EACH_TEXT",
    "JSON_OBJECT_AGG", "JSON_OBJECT_KEYS", "JSON_TYPEOF", "LAG", "LAST_VALUE", "LEAD",
    "LEAST", "LEFT", "LENGTH", "LN", "LOG", "LOG10", "LOWER", "LPAD", "LTRIM", "MAKE_DATE",
    "MAKE_INTERVAL", "MAKE_TIMESTAMP", "MAX", "MD5", "MIN", "MOD", "MODE", "NOW",
    "NTH_VALUE", "NTILE", "NULLIF", "NUM_NONNULLS", "NUM_NULLS", "OBJ_DESCRIPTION",
    "OCTET_LENGTH", "OVERLAY", "PERCENTILE_CONT", "PERCENTILE_DISC", "PERCENT_RANK",
    "PG_COLUMN_SIZE", "PG_DATABASE_SIZE", "PG_GET_CONSTRAINTDEF", "PG_GET_FUNCTIONDEF",
    "PG_GET_INDEXDEF", "PG_GET_VIEWDEF", "PG_INDEXES_SIZE", "PG_RELATION_SIZE",
    "PG_SIZE_PRETTY", "PG_TABLE_SIZE", "PG_TOTAL_RELATION_SIZE", "PG_TYPEOF", "POSITION",
    "POWER", "QUOTE_IDENT", "QUOTE_LITERAL", "RANDOM", "RANK", "REGEXP_COUNT",
    "REGEXP_MATCH", "REGEXP_MATCHES", "REGEXP_REPLACE", "REGEXP_SPLIT_TO_ARRAY",
    "REGEXP_SPLIT_TO_TABLE", "REPEAT", "REVERSE", "RIGHT", "ROUND", "ROW_NUMBER",
    "ROW_TO_JSON", "RPAD", "RTRIM", "SIGN", "SPLIT_PART", "SQRT", "STARTS_WITH",
    "STATEMENT_TIMESTAMP", "STDDEV", "STDDEV_POP", "STDDEV_SAMP", "STRING_AGG",
    "STRING_TO_ARRAY", "STRING_TO_TABLE", "STRPOS", "SUBSTR", "SUBSTRING", "SUM", "TO_CHAR",
    "TO_DATE", "TO_JSON", "TO_JSONB", "TO_NUMBER", "TO_TIMESTAMP", "TO_TSQUERY",
    "TO_TSVECTOR", "TRANSLATE", "TRIM", "TRUNC", "UNNEST", "UPPER", "VARIANCE", "VAR_POP",
    "VAR_SAMP", "VERSION", "WIDTH_BUCKET",
];

pub(super) fn only_reads(script: &str) -> bool {
    let statements = statements::split(script);
    !statements.is_empty()
        && statements
            .iter()
            .all(|statement| statement_only_reads(statement.text))
}

fn statement_only_reads(text: &str) -> bool {
    let mut pieces = Vec::new();
    let end = State::Code.scan(text, |piece, range| {
        if piece != Piece::Comment {
            pieces.push((
                piece,
                text.get(range).unwrap_or_default().to_ascii_uppercase(),
            ));
        }
    });
    // The server would refuse it, or read it differently.
    if end != State::Code {
        return false;
    }
    let is_word = |index: Option<usize>, list: &[&str]| {
        let piece = index.and_then(|index| pieces.get(index));
        piece.is_some_and(|(piece, text)| {
            *piece == Piece::Word && list.binary_search(&text.as_str()).is_ok()
        })
    };
    let is_sign = |index: Option<usize>, sign: &str| {
        let piece = index.and_then(|index| pieces.get(index));
        piece.is_some_and(|(piece, text)| *piece == Piece::Sign && text == sign)
    };
    if !is_word(Some(0), &["SELECT", "SHOW", "TABLE", "VALUES", "WITH"]) {
        return false;
    }
    pieces.iter().enumerate().all(|(index, (piece, text))| {
        let before = |steps| index.checked_sub(steps);
        match piece {
            Piece::Word => !is_word(Some(index), NOT_READING),
            Piece::Sign if text == "(" => match before(1).and_then(|index| pieces.get(index)) {
                Some((Piece::Word, _)) => {
                    // `AS v (n)` and `WITH a (x) AS` name columns.
                    let names_columns = is_word(before(2), &["AS", "RECURSIVE", "WITH"]);
                    let known = is_word(before(1), BEFORE_BRACKET) || is_word(before(1), FUNCTIONS);
                    names_columns || known && !is_sign(before(2), ".")
                }
                Some((Piece::Name, _)) => false,
                _ => true,
            },
            _ => true,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lists_can_be_searched() {
        for list in [NOT_READING, BEFORE_BRACKET, FUNCTIONS] {
            assert!(list.is_sorted_by(|a, b| a < b));
        }
    }

    #[test]
    fn plain_queries_only_read() {
        for script in [
            "SELECT * FROM public.orders;",
            "select \"into\", 'DROP TABLE a', $$ DELETE $$ from a -- DELETE",
            "SELECT 1; SELECT 2; TABLE a; SHOW timezone",
            "SELECT count(*) FILTER (WHERE b IN (1, 2)), a::numeric(5, 2) FROM a",
            "WITH a (x) AS (SELECT 1) SELECT * FROM a JOIN b ON (a.x = b.x)",
            "WITH a AS MATERIALIZED (SELECT now()) SELECT * FROM a",
            "SELECT * FROM (VALUES (1), (2)) AS v (n) ORDER BY n LIMIT 5",
            "SELECT müşteri, sum(tutar) OVER (PARTITION BY ad) FROM satış",
        ] {
            assert!(only_reads(script), "{script}");
        }
    }

    #[test]
    fn everything_else_might_change_something() {
        for script in [
            "",
            "INSERT INTO a VALUES (1)",
            "WITH a AS (DELETE FROM b RETURNING *) SELECT * FROM a",
            "SELECT * INTO b FROM a",
            "SELECT * FROM a FOR UPDATE",
            "SELECT * FROM a FOR KEY SHARE",
            "SELECT nextval('numbers')",
            "SELECT pg_catalog.setval('a', 1)",
            "SELECT my_function(1)",
            "SELECT \"count\"(1)",
            "SELECT public.count(1)",
            "SELECT * FROM a, f(1)",
            "EXPLAIN ANALYZE DELETE FROM a",
            "SELECT 1; VACUUM",
            "DO $$ BEGIN END $$",
            "BEGIN; SELECT 1",
            "CALL p()",
            "SELECT 'open",
            "SELECT 1 /* open",
        ] {
            assert!(!only_reads(script), "{script}");
        }
    }
}
