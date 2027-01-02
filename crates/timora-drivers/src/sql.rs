//! What the SQL dialects have in common when a text is read and not run: finding
//! statements without a condition, laying them out, and knowing which names fit.
//!
//! Each driver turns its script into [`Token`]s with its own scanner, so that quotes
//! and comments are those of its database. Nothing here is a parser. What it does
//! not know it leaves alone.

pub(crate) mod complete;
pub(crate) mod format;
pub(crate) mod unconditional;

#[cfg(test)]
mod tests;

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Text,
    /// A name in quotes or brackets.
    Name,
    Comment,
    /// A keyword or a name.
    Word,
    /// A number, a variable or a parameter.
    Value,
    /// One character that is none of the above, and no space.
    Sign,
    /// Where the script is cut before it is sent, such as a line with `GO`.
    Cut,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Token<'a> {
    pub part: Part,
    pub text: &'a str,
    /// Where it is in the script.
    pub range: Range<usize>,
}

impl Token<'_> {
    /// Whether it is this keyword, which is given in capitals.
    pub fn is(&self, word: &str) -> bool {
        self.part == Part::Word && self.text.eq_ignore_ascii_case(word)
    }

    pub fn is_one_of(&self, words: &[&str]) -> bool {
        words.iter().any(|word| self.is(word))
    }

    pub fn is_sign(&self, sign: &str) -> bool {
        self.part == Part::Sign && self.text == sign
    }

    pub fn opens(&self) -> bool {
        self.part == Part::Sign && matches!(self.text, "(" | "[" | "{")
    }

    pub fn closes(&self) -> bool {
        self.part == Part::Sign && matches!(self.text, ")" | "]" | "}")
    }

    /// Ends every statement.
    pub fn is_end(&self) -> bool {
        self.part == Part::Cut || self.is_sign(";")
    }
}

/// Adds a token. A doubled quote ends a quoted part and begins the next, which are one
/// token here.
pub(crate) fn push<'a>(
    tokens: &mut Vec<Token<'a>>,
    script: &'a str,
    part: Part,
    range: Range<usize>,
) {
    if matches!(part, Part::Text | Part::Name | Part::Comment)
        && let Some(last) = tokens.last_mut()
        && last.part == part
        && last.range.end == range.start
        // Two comments can touch as well.
        && (part != Part::Comment || !starts_comment(script, range.start))
    {
        last.range.end = range.end;
        last.text = script.get(last.range.clone()).unwrap_or_default();
        return;
    }
    tokens.push(Token {
        part,
        text: script.get(range.clone()).unwrap_or_default(),
        range,
    });
}

/// Makes the last token longer, which goes on in the next line.
pub(crate) fn extend<'a>(tokens: &mut [Token<'a>], script: &'a str, end: usize) {
    if let Some(last) = tokens.last_mut() {
        last.range.end = end;
        last.text = script.get(last.range.clone()).unwrap_or_default();
    }
}

fn starts_comment(script: &str, at: usize) -> bool {
    let rest = script.get(at..).unwrap_or_default();
    ["--", "/*", "#"]
        .iter()
        .any(|start| rest.starts_with(start))
}

/// What differs between the dialects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Dialect {
    /// A statement can begin without a semicolon before it, as in T-SQL. A routine then
    /// goes up to the next [`Part::Cut`].
    pub loose: bool,
}

/// Words that make the `UPDATE` or `DELETE` after them part of something else, such as
/// `ON DELETE CASCADE`, `FOR UPDATE`, `GRANT DELETE` or `AFTER UPDATE`.
const NOT_BEFORE_STATEMENT: &[&str] = &[
    "AFTER", "BEFORE", "DENY", "EXPLAIN", "FOR", "GRANT", "KEY", "OF", "ON", "OR", "PLAN", "REVOKE",
];

/// Whether the statement with this verb begins here. `tokens` has no comments.
pub(crate) fn begins_change(tokens: &[Token], index: usize) -> bool {
    let Some(token) = tokens.get(index) else {
        return false;
    };
    if !token.is_one_of(&["DELETE", "INSERT", "UPDATE"]) {
        return false;
    }
    let before = index.checked_sub(1).and_then(|before| tokens.get(before));
    let after = tokens.get(index + 1);
    if let Some(before) = before {
        // `a, UPDATE` is a list of permissions, `o.delete` a name and `= UPDATE` nothing.
        let is_part = match before.part {
            Part::Sign => !matches!(before.text, ";" | "(" | ")"),
            Part::Word => before.is_one_of(NOT_BEFORE_STATEMENT),
            _ => false,
        };
        if is_part {
            return false;
        }
    }
    match after {
        // `UPDATE(column)` in a trigger, and `INSERT(text, …)`.
        Some(after) if after.is_sign("(") => false,
        // `DO UPDATE SET` and `THEN UPDATE SET`.
        Some(after) if token.is("UPDATE") => !after.is("SET") && !after.is_end(),
        // The `THEN DELETE` and `THEN INSERT` of a `MERGE`.
        Some(after) => {
            !after.is_end() && !after.closes() && !after.is_one_of(&["OUTPUT", "RETURNING", "WHEN"])
        }
        None => false,
    }
}

/// If a routine is defined here, whose statements do not run now: where it ends.
pub(crate) fn end_of_routine(tokens: &[Token], index: usize, dialect: Dialect) -> Option<usize> {
    let rest = tokens.get(index..)?;
    let before = index.checked_sub(1).and_then(|before| tokens.get(before));
    if !rest.first()?.is_one_of(&["ALTER", "CREATE"]) || before.is_some_and(|token| !token.is_end())
    {
        return None;
    }
    let kinds = [
        "EVENT",
        "FUNCTION",
        "PACKAGE",
        "PROC",
        "PROCEDURE",
        "TRIGGER",
    ];
    let skipped = [
        "AGGREGATE",
        "ALTER",
        "CONSTRAINT",
        "OR",
        "REPLACE",
        "TEMP",
        "TEMPORARY",
    ];
    let mut words = rest.iter().skip(1);
    let first = words.find(|token| !token.is_one_of(&skipped))?;
    // The name of the definer can have several parts.
    let is_routine = first.is_one_of(&kinds)
        || (first.is("DEFINER") && words.take(8).any(|token| token.is_one_of(&kinds)));
    if !is_routine {
        return None;
    }
    let mut blocks = 0_usize;
    let end = rest.iter().enumerate().find_map(|(place, token)| {
        let after = rest.get(place + 1);
        if token.is_one_of(&["BEGIN", "CASE"]) {
            // `END CASE` closes what `CASE` opened.
            let closes = place.checked_sub(1).and_then(|before| rest.get(before));
            if !closes.is_some_and(|before| before.is("END")) {
                blocks += 1;
            }
        } else if token.is("END")
            && !after
                .is_some_and(|after| after.is_one_of(&["FOR", "IF", "LOOP", "REPEAT", "WHILE"]))
        {
            blocks = blocks.saturating_sub(1);
        }
        let ends = match dialect.loose {
            true => token.part == Part::Cut,
            false => token.part == Part::Cut || (token.is_sign(";") && blocks == 0),
        };
        ends.then_some(index + place)
    });
    Some(end.unwrap_or(tokens.len()))
}

/// Words that begin another statement where no semicolon is needed.
const STATEMENTS: &[&str] = &[
    "ALTER",
    "BACKUP",
    "BEGIN",
    "BREAK",
    "CLOSE",
    "COMMIT",
    "CONTINUE",
    "CREATE",
    "DBCC",
    "DEALLOCATE",
    "DECLARE",
    "DELETE",
    "DENY",
    "DROP",
    "ELSE",
    "END",
    "EXEC",
    "EXECUTE",
    "FETCH",
    "GOTO",
    "GRANT",
    "IF",
    "INSERT",
    "KILL",
    "MERGE",
    "OPEN",
    "PRINT",
    "RAISERROR",
    "RESTORE",
    "RETURN",
    "REVERT",
    "REVOKE",
    "ROLLBACK",
    "SAVE",
    "SELECT",
    "SET",
    "THROW",
    "TRUNCATE",
    "UPDATE",
    "USE",
    "WAITFOR",
    "WHILE",
];

/// Goes through a statement, one token at a time, and knows where it ends.
#[derive(Default)]
pub(crate) struct Inside {
    pub depth: usize,
    /// Open `CASE … END`, which have an `ELSE` and an `END` of their own.
    cases: usize,
}

impl Inside {
    /// Whether the token is directly in the statement, and not in brackets or a `CASE`.
    pub fn is_top(&self) -> bool {
        self.depth == 0 && self.cases == 0
    }

    /// Takes the next token. `false` if the statement ended before it.
    pub fn enter(&mut self, token: &Token) -> bool {
        if token.part == Part::Cut || (token.is_sign(";") && self.depth == 0) {
            return false;
        }
        if token.opens() {
            self.depth += 1;
        } else if token.closes() {
            if self.depth == 0 {
                return false;
            }
            self.depth -= 1;
        } else if self.depth == 0 && token.is("CASE") {
            self.cases += 1;
        } else if self.depth == 0 && self.cases > 0 && token.is("END") {
            self.cases -= 1;
        }
        true
    }
}
