//! Tells whether running a script a second time is certain to change nothing.
//!
//! A wrong yes could change data twice, a wrong no only asks the user. So this says no to
//! everything it does not know.

use super::{
    scanner::{Piece, State},
    script::is_code,
};

const STARTS: &[&str] = &[
    "DESC", "DESCRIBE", "SELECT", "SHOW", "TABLE", "VALUES", "WITH",
];

/// Words that write something or lock rows. `INTO` writes a file or a variable.
const CHANGES: &[&str] = &[
    "DELETE",
    "INSERT",
    "INTO",
    "LOCK",
    "PROCEDURE",
    "REPLACE",
    "SHARE",
    "UPDATE",
];

/// What may stand before a bracket. Any other name could be a function of the user, which
/// can write, or one like `GET_LOCK` and `SLEEP`. Sorted.
#[rustfmt::skip]
const BEFORE_BRACKET: &[&str] = &[
    "ABS", "ALL", "AND", "ANY", "AS", "ASCII", "AVG", "BETWEEN", "BINARY", "BIT_COUNT", "BY",
    "CASE", "CAST", "CEIL", "CEILING", "CHAR", "CHAR_LENGTH", "COALESCE", "CONCAT", "CONCAT_WS",
    "CONVERT", "COUNT", "CUME_DIST", "CURDATE", "CURRENT_TIMESTAMP", "CURTIME", "DATE",
    "DATEDIFF", "DATETIME", "DATE_ADD", "DATE_FORMAT", "DATE_SUB", "DAY", "DAYNAME",
    "DAYOFMONTH", "DAYOFWEEK", "DAYOFYEAR", "DECIMAL", "DENSE_RANK", "DISTINCT", "DIV", "ELSE",
    "EXCEPT", "EXISTS", "EXTRACT", "FIELD", "FIND_IN_SET", "FIRST_VALUE", "FLOOR", "FORMAT",
    "FROM", "FROM_UNIXTIME", "GREATEST", "GROUPING", "GROUP_CONCAT", "HAVING", "HEX", "HOUR",
    "IF", "IFNULL", "IN", "INDEX", "INSTR", "INTERSECT", "INTERVAL", "ISNULL", "JOIN",
    "JSON_ARRAY", "JSON_ARRAYAGG", "JSON_CONTAINS", "JSON_EXTRACT", "JSON_KEYS", "JSON_LENGTH",
    "JSON_OBJECT", "JSON_OBJECTAGG", "JSON_UNQUOTE", "JSON_VALID", "JSON_VALUE", "KEY", "LAG",
    "LAST_VALUE", "LEAD", "LEAST", "LEFT", "LENGTH", "LIKE", "LN", "LOCATE", "LOG", "LOG10",
    "LOG2", "LOWER", "LPAD", "LTRIM", "MAX", "MD5", "MICROSECOND", "MIN", "MINUTE", "MOD",
    "MONTH", "MONTHNAME", "NOT", "NOW", "NTH_VALUE", "NTILE", "NULLIF", "ON", "OR", "OVER",
    "PARTITION", "PERCENT_RANK", "POW", "POWER", "QUARTER", "RAND", "RANK", "REGEXP",
    "REGEXP_LIKE", "REGEXP_REPLACE", "REGEXP_SUBSTR", "REPEAT", "REVERSE", "RIGHT", "ROUND",
    "ROW", "ROW_NUMBER", "RPAD", "RTRIM", "SECOND", "SELECT", "SHA1", "SHA2", "SIGN", "SIGNED",
    "SOME", "SQRT", "STDDEV", "STD", "STR_TO_DATE", "SUBSTR", "SUBSTRING", "SUBSTRING_INDEX",
    "SUM", "THEN", "TIME", "TIMEDIFF", "TIMESTAMP", "TIMESTAMPADD", "TIMESTAMPDIFF",
    "TIME_FORMAT", "TIME_TO_SEC", "TRIM", "TRUNCATE", "UNHEX", "UNION", "UNIX_TIMESTAMP",
    "UPPER", "USING", "UTC_TIMESTAMP", "UUID", "VALUES", "VARIANCE", "WEEK", "WEEKDAY", "WHEN",
    "WHERE", "WITH", "XOR", "YEAR",
];

pub(super) fn only_reads(script: &str) -> bool {
    let mut pieces = Vec::new();
    let mut reads = true;
    let end = State::Code.scan(script, |piece, range| {
        let text = script.get(range).unwrap_or_default();
        match piece {
            Piece::Comment => reads &= !is_code(text),
            _ => pieces.push((piece, text)),
        }
    });
    let is_in =
        |text: &str, words: &[&str]| words.iter().any(|word| text.eq_ignore_ascii_case(word));
    let mut starts = true;
    let mut statements = 0;
    let mut before = "";
    for (index, (piece, text)) in pieces.iter().enumerate() {
        let next = pieces.get(index + 1).map(|(_, next)| *next);
        if *text == ";" {
            starts = true;
            before = "";
            continue;
        }
        if starts {
            statements += 1;
            starts = false;
            // It explains the statement after it, unless `ANALYZE` runs that as well.
            let explains =
                is_in(text, &["EXPLAIN"]) && next.is_some_and(|next| is_in(next, STARTS));
            reads &= *piece == Piece::Word && (is_in(text, STARTS) || explains);
        }
        let is_name = before == ".";
        match piece {
            Piece::Word if !is_name && is_in(text, CHANGES) => reads = false,
            Piece::Word if next == Some("(") => {
                reads &= !is_name && is_in(text, BEFORE_BRACKET);
            }
            Piece::Name if next == Some("(") => reads = false,
            // `:=` sets a variable.
            Piece::Sign if *text == ":" => reads = false,
            _ => {}
        }
        before = text;
    }
    reads && statements > 0 && end == State::Code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_sorted() {
        let sorted = |list: &[&str]| list.is_sorted_by(|a, b| a < b);
        assert!(sorted(STARTS) && sorted(CHANGES));
    }

    #[test]
    fn plain_queries_only_read() {
        for script in [
            "SELECT * FROM orders",
            "select `into`, \"delete\", o.update, 'DROP TABLE a' from a o -- DELETE",
            "/* DELETE */ SELECT count(*), max(id) FROM a WHERE id IN (1, 2) # x\n; SHOW TABLES;",
            "WITH a AS (SELECT 1) SELECT * FROM a",
            "EXPLAIN SELECT 1",
            "DESCRIBE a",
        ] {
            assert!(only_reads(script), "{script}");
        }
    }

    #[test]
    fn everything_else_might_change_something() {
        for script in [
            "",
            "-- nothing",
            "INSERT INTO a VALUES (1)",
            "SELECT 1; DELETE FROM a",
            "SELECT 1 /*! INTO OUTFILE 'a' */",
            "SELECT 1 INTO @a",
            "SELECT @a := 1",
            "SELECT * FROM a FOR UPDATE",
            "SELECT * FROM a LOCK IN SHARE MODE",
            "SELECT my_function(1)",
            "SELECT my_function (1)",
            "SELECT shop.count(1)",
            "SELECT `count`(1)",
            "SELECT GET_LOCK('a', 1)",
            "WITH a AS (SELECT 1) DELETE FROM b",
            "EXPLAIN ANALYZE SELECT 1",
            "CALL a()",
            "SET @a = 1",
            "BEGIN; SELECT 1",
            "SELECT 'open",
            "SELECT 1 /* open",
        ] {
            assert!(!only_reads(script), "{script}");
        }
    }
}
