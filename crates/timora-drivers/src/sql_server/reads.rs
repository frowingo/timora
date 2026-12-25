//! Tells whether running a script a second time is certain to change nothing.
//!
//! A wrong yes could change data twice, a wrong no only asks the user. So this
//! says no to everything it does not know.

use std::{iter::Peekable, str::Chars};

use super::batches;

/// Words that change something, or start a statement this does not know. Many
/// are allowed as names as well, which is then a wrong no.
const NOT_READING: &[&str] = &[
    "ADD",
    "ALTER",
    "BACKUP",
    "BEGIN",
    "BULK",
    "CHECKPOINT",
    "CLOSE",
    "COMMIT",
    "CONVERSATION",
    "CREATE",
    "CURSOR",
    "DBCC",
    "DEALLOCATE",
    "DELETE",
    "DENY",
    "DISABLE",
    "DROP",
    "ENABLE",
    "EXEC",
    "EXECUTE",
    "FILLFACTOR",
    "GOTO",
    "GRANT",
    "IF",
    "INSERT",
    "INTO",
    "KILL",
    "LINENO",
    "LOAD",
    "MERGE",
    "OPEN",
    "OPENDATASOURCE",
    "OPENQUERY",
    "OPENROWSET",
    "OPENXML",
    "PRINT",
    "RAISERROR",
    "READTEXT",
    "RECEIVE",
    "RECONFIGURE",
    "RENAME",
    "RESTORE",
    "RETURN",
    "REVERT",
    "REVOKE",
    "ROLLBACK",
    "SAVE",
    "SEND",
    "SET",
    "SETUSER",
    "SHUTDOWN",
    "THROW",
    "TRAN",
    "TRANSACTION",
    "TRIGGER",
    "TRUNCATE",
    "UPDATE",
    "UPDATETEXT",
    "WAITFOR",
    "WHILE",
    "WRITETEXT",
];

/// What may stand before a bracket. Any other name could be a function of the
/// user, and those can call code outside of the database.
const BEFORE_BRACKET: &[&str] = &[
    // Syntax
    "ALL",
    "AND",
    "ANY",
    "APPLY",
    "AS",
    "BETWEEN",
    "BY",
    "CASE",
    "CUBE",
    "DISTINCT",
    "ELSE",
    "EXCEPT",
    "EXISTS",
    "FROM",
    "GROUP",
    "HAVING",
    "IN",
    "INDEX",
    "INTERSECT",
    "JOIN",
    "LIKE",
    "NOT",
    "OFFSET",
    "ON",
    "OPTION",
    "OR",
    "OVER",
    "PIVOT",
    "ROLLUP",
    "SELECT",
    "SETS",
    "SOME",
    "TABLE",
    "TABLESAMPLE",
    "THEN",
    "TOP",
    "UNION",
    "UNPIVOT",
    "VALUES",
    "WHEN",
    "WHERE",
    "WITH",
    // Types
    "BINARY",
    "CHAR",
    "DATETIME2",
    "DATETIMEOFFSET",
    "DECIMAL",
    "FLOAT",
    "NCHAR",
    "NUMERIC",
    "NVARCHAR",
    "TIME",
    "VARBINARY",
    "VARCHAR",
    // Functions
    "ABS",
    "ASCII",
    "AVG",
    "CAST",
    "CEILING",
    "CHARINDEX",
    "CHECKSUM",
    "CHOOSE",
    "COALESCE",
    "CONCAT",
    "CONCAT_WS",
    "CONVERT",
    "COUNT",
    "COUNT_BIG",
    "CUME_DIST",
    "DATALENGTH",
    "DATEADD",
    "DATEDIFF",
    "DATEDIFF_BIG",
    "DATEFROMPARTS",
    "DATENAME",
    "DATEPART",
    "DATETIMEFROMPARTS",
    "DATE_BUCKET",
    "DATETRUNC",
    "DAY",
    "DB_ID",
    "DB_NAME",
    "DENSE_RANK",
    "EOMONTH",
    "EXP",
    "FIRST_VALUE",
    "FLOOR",
    "FORMAT",
    "GENERATE_SERIES",
    "GETDATE",
    "GETUTCDATE",
    "GREATEST",
    "GROUPING",
    "HASHBYTES",
    "IIF",
    "ISDATE",
    "ISJSON",
    "ISNULL",
    "ISNUMERIC",
    "JSON_QUERY",
    "JSON_VALUE",
    "LAG",
    "LAST_VALUE",
    "LEAD",
    "LEAST",
    "LEFT",
    "LEN",
    "LOG",
    "LOG10",
    "LOWER",
    "LTRIM",
    "MAX",
    "MIN",
    "MONTH",
    "NEWID",
    "NTILE",
    "NULLIF",
    "OBJECT_ID",
    "OBJECT_NAME",
    "OPENJSON",
    "PARSE",
    "PATINDEX",
    "PERCENTILE_CONT",
    "PERCENTILE_DISC",
    "PERCENT_RANK",
    "POWER",
    "QUOTENAME",
    "RAND",
    "RANK",
    "REPLACE",
    "REPLICATE",
    "REVERSE",
    "RIGHT",
    "ROUND",
    "ROW_NUMBER",
    "RTRIM",
    "SCHEMA_ID",
    "SCHEMA_NAME",
    "SIGN",
    "SPACE",
    "SQRT",
    "SQUARE",
    "STDEV",
    "STDEVP",
    "STR",
    "STRING_AGG",
    "STRING_SPLIT",
    "STUFF",
    "SUBSTRING",
    "SUM",
    "SYSDATETIME",
    "SYSDATETIMEOFFSET",
    "SYSUTCDATETIME",
    "TRANSLATE",
    "TRIM",
    "TRY_CAST",
    "TRY_CONVERT",
    "TRY_PARSE",
    "UNICODE",
    "UPPER",
    "VAR",
    "VARP",
    "YEAR",
];

pub(super) fn only_reads(script: &str) -> bool {
    let batches = batches::split(script);
    !batches.is_empty()
        && batches
            .iter()
            .all(|batch| tokens(batch.text).is_some_and(|tokens| batch_only_reads(&tokens)))
}

fn batch_only_reads(tokens: &[Token]) -> bool {
    let word = |index: usize| match tokens.get(index) {
        Some(Token::Word(word)) => word.as_str(),
        _ => "",
    };
    tokens.iter().enumerate().all(|(index, token)| {
        let before = index.checked_sub(1).and_then(|before| tokens.get(before));
        let starts = before.is_none_or(|before| *before == Token::Other(';'));
        match token {
            Token::Word(current) => {
                let known_start = ["SELECT", "WITH", "DECLARE", "USE"].contains(&current.as_str());
                (known_start || !starts)
                    && !NOT_READING.contains(&current.as_str())
                    // Takes a number from a sequence.
                    && !(current == "NEXT" && word(index + 1) == "VALUE")
            }
            Token::Other('(') => match before {
                Some(Token::Word(name)) => {
                    let before_name = index.checked_sub(2).and_then(|index| tokens.get(index));
                    let lists_columns =
                        matches!(before_name, Some(Token::Word(word)) if word == "AS" || word == "WITH");
                    let of_schema = before_name == Some(&Token::Other('.'));
                    lists_columns || !of_schema && BEFORE_BRACKET.contains(&name.as_str())
                }
                Some(Token::Name) | None => false,
                Some(Token::Other(_)) => !starts,
            },
            Token::Other(';') => true,
            Token::Name | Token::Other(_) => !starts,
        }
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    /// In capitals.
    Word(String),
    /// A name in brackets or quotes.
    Name,
    /// A sign, or `'` for text and `0` for a number.
    Other(char),
}

/// `None` for anything that the server might read differently.
fn tokens(text: &str) -> Option<Vec<Token>> {
    // Whether one alone ends a comment is not worth finding out.
    if text.replace("\r\n", "\n").contains('\r') {
        return None;
    }
    let mut tokens = Vec::new();
    let mut rest = text.chars().peekable();
    while let Some(first) = rest.next() {
        let token = match (first, rest.peek()) {
            ('-', Some('-')) => {
                while rest.next_if(|next| *next != '\n').is_some() {}
                continue;
            }
            ('/', Some('*')) => {
                skip_comment(&mut rest)?;
                continue;
            }
            ('\'', _) => {
                skip_quoted(&mut rest, '\'')?;
                Token::Other('\'')
            }
            ('"', _) => {
                skip_quoted(&mut rest, '"')?;
                Token::Name
            }
            ('[', _) => {
                skip_quoted(&mut rest, ']')?;
                Token::Name
            }
            _ if first.is_ascii_digit() => {
                let mut number = String::from(first);
                while let Some(next) = rest.next_if(|next| is_part_of_word(*next) || *next == '.') {
                    number.push(next);
                }
                // The server reads `1INTO` as two words.
                let hexadecimal = number.strip_prefix("0x").or(number.strip_prefix("0X"));
                let clear = match hexadecimal {
                    Some(digits) => digits.chars().all(|digit| digit.is_ascii_hexdigit()),
                    None => number
                        .chars()
                        .all(|digit| digit.is_ascii_digit() || digit == '.'),
                };
                if !clear {
                    return None;
                }
                Token::Other('0')
            }
            _ if is_part_of_word(first) && first != '$' => {
                let mut word = String::from(first);
                while let Some(next) = rest.next_if(|next| is_part_of_word(*next)) {
                    word.push(next);
                }
                Token::Word(word.to_ascii_uppercase())
            }
            _ if first.is_ascii_whitespace() => continue,
            _ if first.is_ascii_graphic() && !matches!(first, '$' | '{') => Token::Other(first),
            _ => return None,
        };
        tokens.push(token);
    }
    Some(tokens)
}

fn is_part_of_word(character: char) -> bool {
    // Wide forms of Latin letters could be read as the usual ones.
    let wide = ('\u{ff00}'..='\u{ffef}').contains(&character);
    character.is_alphanumeric() && !wide || matches!(character, '_' | '@' | '#' | '$')
}

fn skip_quoted(rest: &mut Peekable<Chars<'_>>, end: char) -> Option<()> {
    loop {
        // A doubled sign is part of the text.
        if rest.next()? == end && rest.next_if_eq(&end).is_none() {
            return Some(());
        }
    }
}

/// Comments can contain others.
fn skip_comment(rest: &mut Peekable<Chars<'_>>) -> Option<()> {
    rest.next();
    let mut depth = 1;
    while depth > 0 {
        match rest.next()? {
            '/' if rest.next_if_eq(&'*').is_some() => depth += 1,
            '*' if rest.next_if_eq(&'/').is_some() => depth -= 1,
            _ => {}
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::only_reads;

    #[test]
    fn plain_queries_only_read() {
        for script in [
            "SELECT * FROM dbo.orders",
            "select top (10) [into], \"delete\", 'DROP TABLE a' from [dbo].[a b] -- DELETE",
            "SELECT 1; SELECT 2;",
            "/* EXEC a /* b */ */ SELECT COUNT(*), 0x1F, 1.5 FROM a WHERE b IN (1, 2)",
            ";WITH a (x) AS (SELECT 1) SELECT * FROM a JOIN b WITH (NOLOCK) ON (a.x = b.x)",
            "SELECT müşteri, SUM(tutar) OVER (PARTITION BY ad) FROM satış",
            "SELECT * FROM a ORDER BY b OFFSET 5 ROWS FETCH NEXT 5 ROWS ONLY",
            "USE sales\r\nGO\r\nDECLARE @from date = '2024-01-01' SELECT * FROM a WHERE b > @from",
            "SELECT * FROM (VALUES (1), (2)) AS v (n) WHERE EXISTS (SELECT 1)",
            "SELECT * FROM #kept",
        ] {
            assert!(only_reads(script), "{script}");
        }
    }

    #[test]
    fn everything_else_might_change_something() {
        for script in [
            "",
            "INSERT a VALUES (1)",
            "INSERT a OUTPUT inserted.* VALUES (1)",
            "SELECT 1 INSERT a VALUES (1)",
            "SELECT * INTO b FROM a",
            "SELECT 1INTO b",
            "SELECT 1.5INTO b",
            "SELECT 'a'INTO b",
            "SELECT a\u{a0}INTO b",
            "SELECT a ＩＮＴＯ b",
            "SELECT $1INTO b",
            "WITH a AS (SELECT 1 AS x) DELETE FROM a",
            "SELECT 1\nGO\nUPDATE a SET b = 1",
            "sp_who",
            "SELECT 1;\nsp_who",
            "[sp_who]",
            "EXEC sp_who",
            "SELECT NEXT VALUE FOR numbers",
            "SELECT NEXT /* */ VALUE FOR numbers",
            "SELECT dbo.f(1)",
            "SELECT [dbo].[f] (1)",
            "SELECT dbo.count(1)",
            "SELECT * FROM f(1)",
            "SELECT * FROM a, f(1)",
            "SELECT * FROM OPENQUERY(other, 'DELETE a')",
            "SELECT 1 /* open",
            "SELECT 'open",
            "SELECT 1 -- a\rDELETE FROM a",
            "SET NOCOUNT ON; SELECT 1",
            "BEGIN TRAN; SELECT 1",
            "(SELECT 1)",
            "SELECT 1 {call sp_who}",
        ] {
            assert!(!only_reads(script), "{script}");
        }
    }
}
