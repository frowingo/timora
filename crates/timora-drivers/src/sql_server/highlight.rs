//! Colours for T-SQL. It looks at words and not at statements, so there is
//! nothing it can fail to parse. See `docs/decisions/0009-highlighting.md`.

use std::ops::Range;

use timora_core::{Highlighter, LineState, TokenKind};

use crate::sql::complete;

use super::{
    batches::separator,
    scanner::{Piece, State},
};

pub(super) struct TSql;

impl Highlighter for TSql {
    fn after_line(&self, line: &str, start: LineState) -> LineState {
        encode(decode(start).after(line))
    }

    fn tokens(&self, line: &str, start: LineState, found: &mut dyn FnMut(Range<usize>, TokenKind)) {
        let start = decode(start);
        let ends_batch = start == State::Code && separator(line).is_some();
        let mut before = Before::Other;
        start.scan(line, |piece, range| {
            let text = line.get(range.clone()).unwrap_or_default();
            let rest = line.get(range.end..).unwrap_or_default();
            let kind = match piece {
                Piece::Text => Some(TokenKind::Text),
                Piece::Comment => Some(TokenKind::Comment),
                Piece::Number => Some(TokenKind::Number),
                Piece::Name | Piece::Sign => None,
                Piece::Word if text.eq_ignore_ascii_case("GO") => {
                    ends_batch.then_some(TokenKind::Keyword)
                }
                // `o.date` and `dbo.count` are names.
                Piece::Word if before == Before::Dot => None,
                Piece::Word => word(text, before, rest.trim_start().starts_with('(')),
            };
            before = match text {
                "." => Before::Dot,
                _ if text.eq_ignore_ascii_case("BY") => Before::By,
                _ if piece == Piece::Comment => before,
                _ => Before::Other,
            };
            if let Some(kind) = kind {
                found(range, kind);
            }
        });
    }
}

/// What the last piece was, as far as it matters.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Before {
    Dot,
    By,
    Other,
}

/// A name as a query has to write it.
pub(super) fn quoted(name: &str) -> String {
    let is_plain = |character: char| character.is_alphanumeric() || character == '_';
    complete::quoted(name, is_plain, &[KEYWORDS, TYPES], ('[', ']'))
}

fn word(text: &str, before: Before, opens_bracket: bool) -> Option<TokenKind> {
    if text.starts_with(['@', '$']) {
        return Some(TokenKind::Variable);
    }
    let upper = text.to_ascii_uppercase();
    let is_in = |list: &[&str]| list.binary_search(&upper.as_str()).is_ok();
    // `LEFT` and `CONVERT` are in both lists.
    if opens_bracket && is_in(FUNCTIONS) {
        Some(TokenKind::Function)
    } else if is_in(KEYWORDS) || before == Before::By && matches!(&*upper, "SOURCE" | "TARGET") {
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
        State::Quoted(b'"') => 1,
        State::Quoted(_) => 2,
        State::Bracketed => 3,
        State::Comment(depth) => 3 + u64::from(depth),
    })
}

fn decode(state: LineState) -> State {
    match state.0 {
        0 => State::Code,
        1 => State::Quoted(b'"'),
        2 => State::Quoted(b'\''),
        3 => State::Bracketed,
        depth => State::Comment(u32::try_from(depth - 3).unwrap_or(u32::MAX)),
    }
}

/// The reserved words, and others that are rarely names. Sorted, like the lists
/// below.
#[rustfmt::skip]
const KEYWORDS: &[&str] = &[
    "ADD", "AFTER", "ALL", "ALTER", "AND", "ANSI_NULLS", "ANY", "APPLY", "AS", "ASC",
    "AUTHORIZATION", "AUTO", "BACKUP", "BEGIN", "BETWEEN", "BREAK", "BROWSE", "BULK", "BY",
    "CASCADE", "CASE", "CATCH", "CHECK", "CHECKPOINT", "CLOSE", "CLUSTERED", "COALESCE",
    "COLLATE", "COLUMN", "COMMIT", "COMMITTED", "COMPUTE", "CONSTRAINT", "CONTAINS",
    "CONTAINSTABLE", "CONTINUE", "CONVERT", "CREATE", "CROSS", "CUBE", "CURRENT",
    "CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP", "CURRENT_USER", "CURSOR", "DATABASE",
    "DBCC", "DEALLOCATE", "DECLARE", "DEFAULT", "DELAY", "DELETE", "DENY", "DESC", "DISTINCT",
    "DISTRIBUTED", "DOUBLE", "DROP", "ELSE", "ENCRYPTION", "END", "ESCAPE", "EXCEPT", "EXEC",
    "EXECUTE", "EXISTS", "EXIT", "EXTERNAL", "FAST_FORWARD", "FETCH", "FILLFACTOR", "FOLLOWING",
    "FOR", "FORCESEEK", "FOREIGN", "FREETEXT", "FREETEXTTABLE", "FROM", "FULL", "FUNCTION",
    "GOTO", "GRANT", "GROUP", "HAVING", "HOLDLOCK", "IDENTITY", "IDENTITY_INSERT", "IF", "IN",
    "INCLUDE", "INDEX", "INNER", "INSERT", "INSTEAD", "INTERSECT", "INTO", "IS", "ISOLATION",
    "JOIN", "KEY", "KILL", "LEFT", "LIKE", "LOCAL", "MATCHED", "MAXDOP", "MAXRECURSION",
    "MERGE", "NATIONAL", "NEXT", "NOCHECK", "NOCOUNT", "NOEXPAND", "NOLOCK", "NONCLUSTERED",
    "NOT", "NOWAIT", "NULL", "NULLIF", "OF", "OFF", "OFFSET", "OFFSETS", "ON", "ONLY", "OPEN",
    "OPENDATASOURCE", "OPENQUERY", "OPENROWSET", "OPENXML", "OPTION", "OR", "ORDER", "OUTER",
    "OUTPUT", "OVER", "PAGLOCK", "PARTITION", "PERCENT", "PERSISTED", "PIVOT", "PLAN",
    "PRECEDING", "PRIMARY", "PRINT", "PROC", "PROCEDURE", "PUBLIC", "QUOTED_IDENTIFIER",
    "RAISERROR", "READ", "READCOMMITTED", "READONLY", "READPAST", "READTEXT", "READUNCOMMITTED",
    "RECOMPILE", "RECONFIGURE", "REFERENCES", "REPEATABLE", "REPEATABLEREAD", "REPLICATION",
    "RESTORE", "RESTRICT", "RETURN", "RETURNS", "REVERT", "REVOKE", "RIGHT", "ROLLBACK",
    "ROLLUP", "ROWCOUNT", "ROWGUIDCOL", "ROWLOCK", "ROWS", "SAVE", "SCHEMA", "SCHEMABINDING",
    "SELECT", "SEQUENCE", "SERIALIZABLE", "SESSION_USER", "SET", "SETUSER", "SHUTDOWN",
    "SNAPSHOT", "SOME", "STATISTICS", "SYSTEM_USER", "TABLE", "TABLESAMPLE", "TABLOCK",
    "TABLOCKX", "TEXTSIZE", "THEN", "THROW", "TIES", "TO", "TOP", "TRAN", "TRANSACTION",
    "TRIGGER", "TRUNCATE", "TRY", "UNBOUNDED", "UNCOMMITTED", "UNION", "UNIQUE", "UNPIVOT",
    "UPDATE", "UPDATETEXT", "UPDLOCK", "USE", "USER", "USING", "VALUES", "VIEW", "WAITFOR", "WHEN",
    "WHERE", "WHILE", "WITH", "WITHIN", "WRITETEXT", "XACT_ABORT", "XLOCK", "ZONE",
];

/// Words for types.
#[rustfmt::skip]
const TYPES: &[&str] = &[
    "BIGINT", "BINARY", "BIT", "CHAR", "CHARACTER", "DATE", "DATETIME", "DATETIME2",
    "DATETIMEOFFSET", "DEC", "DECIMAL", "FLOAT", "GEOGRAPHY", "GEOMETRY", "HIERARCHYID",
    "IMAGE", "INT", "INTEGER", "JSON", "MONEY", "NCHAR", "NTEXT", "NUMERIC", "NVARCHAR", "REAL",
    "ROWVERSION", "SMALLDATETIME", "SMALLINT", "SMALLMONEY", "SQL_VARIANT", "SYSNAME", "TEXT",
    "TIME", "TIMESTAMP", "TINYINT", "UNIQUEIDENTIFIER", "VARBINARY", "VARCHAR", "VARYING",
    "VECTOR", "XML",
];

/// Coloured only in front of a bracket.
#[rustfmt::skip]
const FUNCTIONS: &[&str] = &[
    "ABS", "ACOS", "APPROX_COUNT_DISTINCT", "APP_NAME", "ASCII", "ASIN", "ATAN", "ATN2", "AVG",
    "BINARY_CHECKSUM", "CAST", "CEILING", "CHAR", "CHARINDEX", "CHECKSUM", "CHECKSUM_AGG",
    "CHOOSE", "COALESCE", "COL_LENGTH", "COL_NAME", "CONCAT", "CONCAT_WS", "CONVERT", "COS",
    "COT", "COUNT", "COUNT_BIG", "CUME_DIST", "CURSOR_STATUS", "DATALENGTH", "DATEADD",
    "DATEDIFF", "DATEDIFF_BIG", "DATEFROMPARTS", "DATENAME", "DATEPART", "DATETIME2FROMPARTS",
    "DATETIMEFROMPARTS", "DATETRUNC", "DATE_BUCKET", "DAY", "DB_ID", "DB_NAME", "DEGREES",
    "DENSE_RANK", "DIFFERENCE", "EOMONTH", "ERROR_LINE", "ERROR_MESSAGE", "ERROR_NUMBER",
    "ERROR_PROCEDURE", "ERROR_SEVERITY", "ERROR_STATE", "EXP", "FIRST_VALUE", "FLOOR", "FORMAT",
    "FORMATMESSAGE", "GENERATE_SERIES", "GETDATE", "GETUTCDATE", "GREATEST", "GROUPING",
    "GROUPING_ID", "HASHBYTES", "HAS_PERMS_BY_NAME", "HOST_NAME", "IDENT_CURRENT", "IIF",
    "INDEXPROPERTY", "ISDATE", "ISJSON", "ISNULL", "ISNUMERIC", "JSON_ARRAY", "JSON_MODIFY",
    "JSON_OBJECT", "JSON_QUERY", "JSON_VALUE", "LAG", "LAST_VALUE", "LEAD", "LEAST", "LEFT",
    "LEN", "LOG", "LOG10", "LOWER", "LTRIM", "MAX", "MIN", "MONTH", "NCHAR", "NEWID",
    "NEWSEQUENTIALID", "NTILE", "NULLIF", "OBJECTPROPERTY", "OBJECT_DEFINITION", "OBJECT_ID",
    "OBJECT_NAME", "OBJECT_SCHEMA_NAME", "OPENJSON", "ORIGINAL_LOGIN", "PARSE", "PARSENAME",
    "PATINDEX", "PERCENTILE_CONT", "PERCENTILE_DISC", "PERCENT_RANK", "PI", "POWER",
    "QUOTENAME", "RADIANS", "RAND", "RANK", "REPLACE", "REPLICATE", "REVERSE", "RIGHT", "ROUND",
    "ROW_NUMBER", "RTRIM", "SCHEMA_ID", "SCHEMA_NAME", "SCOPE_IDENTITY", "SERVERPROPERTY",
    "SIGN", "SIN", "SOUNDEX", "SPACE", "SQRT", "SQUARE", "STDEV", "STDEVP", "STR", "STRING_AGG",
    "STRING_ESCAPE", "STRING_SPLIT", "STUFF", "SUBSTRING", "SUM", "SUSER_SNAME", "SWITCHOFFSET",
    "SYSDATETIME", "SYSDATETIMEOFFSET", "SYSUTCDATETIME", "TAN", "TODATETIMEOFFSET",
    "TRANSLATE", "TRIM", "TRY_CAST", "TRY_CONVERT", "TRY_PARSE", "TYPE_NAME", "UNICODE",
    "UPPER", "USER_NAME", "VAR", "VARP", "XACT_STATE", "YEAR",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The coloured parts of a script, as `kind:text`, and names as they are.
    fn colours(script: &str) -> Vec<String> {
        let mut state = LineState::default();
        let mut parts = Vec::new();
        for line in script.lines() {
            TSql.tokens(line, state, &mut |range, kind| {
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
            state = TSql.after_line(line, state);
        }
        parts
    }

    /// Checks which words are keywords, and that nothing else is.
    fn assert_keywords(script: &str, expected: &str) {
        let found = colours(script);
        let found: Vec<_> = found
            .iter()
            .filter_map(|part| part.strip_prefix("key:"))
            .collect();
        assert_eq!(found.join(" "), expected, "{script}");
    }

    #[test]
    fn the_lists_can_be_searched() {
        for list in [KEYWORDS, TYPES, FUNCTIONS] {
            assert!(list.is_sorted_by(|a, b| a < b));
            assert!(list.iter().all(|word| *word == word.to_ascii_uppercase()));
        }
    }

    #[test]
    fn top_leaves_the_rest_of_the_statement_alone() {
        assert_eq!(
            colours("select TOP (10) PERCENT WITH TIES o.date, name FROM dbo.Orders ORDER BY 1"),
            [
                "key:select",
                "key:TOP",
                "num:10",
                "key:PERCENT",
                "key:WITH",
                "key:TIES",
                "key:FROM",
                "key:ORDER",
                "key:BY",
                "num:1",
            ]
        );
    }

    #[test]
    fn common_statements_have_their_keywords() {
        for (script, keywords) in [
            (
                "SELECT [select], [a]]from], \"where\" FROM [my schema].[Order Details]",
                "SELECT FROM",
            ),
            (
                "SELECT * INTO #temp FROM ##all; DROP TABLE #temp",
                "SELECT INTO FROM DROP TABLE",
            ),
            (
                "BEGIN TRY\nTHROW\nEND TRY\nBEGIN CATCH\nEND CATCH",
                "BEGIN TRY THROW END TRY BEGIN CATCH END CATCH",
            ),
            (
                "SELECT 1 FROM a CROSS APPLY f(a.id) b OUTER APPLY g(1) c",
                "SELECT FROM CROSS APPLY OUTER APPLY",
            ),
            (
                "SELECT 1 FROM Orders o WITH (NOLOCK) WHERE 1 = 1",
                "SELECT FROM WITH NOLOCK WHERE",
            ),
            (
                "MERGE t AS target USING s ON 1 = 1 WHEN NOT MATCHED BY TARGET THEN DELETE \
                 OUTPUT $action;",
                "MERGE AS USING ON WHEN NOT MATCHED BY TARGET THEN DELETE OUTPUT",
            ),
        ] {
            assert_keywords(script, keywords);
        }
    }

    #[test]
    fn values_variables_types_and_functions_are_told_apart() {
        assert_eq!(
            colours("DECLARE @n nvarchar(50) = N'it''s', @x int = 0x1F + @@ROWCOUNT -- SELECT"),
            [
                "key:DECLARE",
                "var:@n",
                "type:nvarchar",
                "num:50",
                "text:N'it'",
                "text:'s'",
                "var:@x",
                "type:int",
                "num:0x1F",
                "var:@@ROWCOUNT",
                "note:-- SELECT",
            ]
        );
        assert_eq!(
            colours("SELECT LEFT(a, 1), count (*), dbo.count(1), len FROM a LEFT JOIN müşteri"),
            [
                "key:SELECT",
                "call:LEFT",
                "num:1",
                "call:count",
                "num:1",
                "key:FROM",
                "key:LEFT",
                "key:JOIN",
            ]
        );
    }

    #[test]
    fn go_is_a_keyword_only_where_it_ends_a_batch() {
        assert_eq!(
            colours("GO\n go 5 -- again\nSELECT go\n'\nGO\n'"),
            [
                "key:GO",
                "key:go",
                "num:5",
                "note:-- again",
                "key:SELECT",
                "text:'",
                "text:GO",
                "text:'",
            ]
        );
    }

    #[test]
    fn text_names_and_comments_continue_on_the_next_line() {
        assert_eq!(
            colours("/* SELECT /* a */\nFROM */ SELECT [a\nFROM] FROM 'b\nFROM' FROM"),
            [
                "note:/* SELECT /* a */",
                "note:FROM */",
                "key:SELECT",
                "key:FROM",
                "text:'b",
                "text:FROM'",
                "key:FROM",
            ]
        );
    }

    #[test]
    fn an_unfinished_statement_does_not_change_the_next_one() {
        for unfinished in [
            "SELECT",
            "SELECT id, FROM",
            "SELECT TOP FROM",
            "SELECT id FROM Orders WHERE (a =",
            "SELECT id FROM Orders WHERE name = AND",
            "INSERT INTO Orders (id",
            "MERGE t USING",
            "BEGIN TRY",
            "SELECT [a] FROM b WHERE c IN (1, 2",
            ") ] SELECT",
        ] {
            let next = "SELECT TOP 5 * FROM b ORDER BY id";
            let both = colours(&format!("{unfinished}\n{next}"));
            assert!(both.ends_with(&colours(next)), "{unfinished}: {both:?}");
        }
    }

    #[test]
    fn every_state_survives_being_stored() {
        for state in [
            State::Code,
            State::Quoted(b'"'),
            State::Quoted(b'\''),
            State::Bracketed,
            State::Comment(1),
            State::Comment(7),
        ] {
            assert_eq!(decode(encode(state)), state);
        }
    }

    #[test]
    fn any_text_can_be_coloured() {
        let signs = [
            "'", "\"", "[", "]", "/*", "*/", "--", "N", "é", "€", "@", ".", "1", " ",
        ];
        for a in signs {
            for b in signs {
                for c in signs {
                    let line = format!("{a}{b}{c}{a}");
                    for start in 0..5 {
                        let mut end = 0;
                        TSql.tokens(&line, LineState(start), &mut |range, _| {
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
