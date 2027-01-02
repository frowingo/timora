//! Knows which names fit where the user is writing.

use timora_core::{Names, Table, WantedNames};

use super::{Dialect, Inside, Part, STATEMENTS, Token};

/// Words after which a table stands.
const BEFORE_TABLE: &[&str] = &["FROM", "INTO", "JOIN", "TABLE", "UPDATE", "USING"];

/// Words after which a value stands, which can be a column. After any other word, as after
/// a name, only a keyword or a new name can follow.
const BEFORE_VALUE: &[&str] = &[
    "ALL",
    "AND",
    "BETWEEN",
    "BY",
    "CASE",
    "DISTINCT",
    "ELSE",
    "HAVING",
    "ILIKE",
    "IN",
    "LIKE",
    "NOT",
    "ON",
    "OR",
    "OUTPUT",
    "RETURNING",
    "SELECT",
    "SET",
    "THEN",
    "WHEN",
    "WHERE",
];

/// Words that cannot be the other name of a table.
const AFTER_TABLE: &[&str] = &[
    "CROSS",
    "EXCEPT",
    "FOR",
    "FULL",
    "GROUP",
    "HAVING",
    "INNER",
    "INTERSECT",
    "JOIN",
    "LEFT",
    "LIMIT",
    "NATURAL",
    "OFFSET",
    "ON",
    "OPTION",
    "ORDER",
    "OUTER",
    "OUTPUT",
    "RETURNING",
    "RIGHT",
    "SELECT",
    "SET",
    "UNION",
    "USING",
    "VALUES",
    "WHERE",
    "WITH",
];

/// A table that the statement names, with its other name if it has one.
struct Named {
    table: Table,
    alias: Option<String>,
}

pub(crate) fn wanted(
    script: &str,
    cursor: usize,
    dialect: Dialect,
    tokens: impl for<'b> Fn(&'b str) -> Vec<Token<'b>>,
) -> Option<WantedNames> {
    let (above, below) = (script.get(..cursor)?, script.get(cursor..)?);
    let in_word = |character: char| character.is_alphanumeric() || character == '_';
    if below.starts_with(in_word) {
        return None;
    }
    let mut before = tokens(above);
    let (mut start, mut end, mut written) = (cursor, cursor, String::new());
    if let Some(last) = before.pop_if(|token| token.range.end == cursor) {
        match last.part {
            Part::Word | Part::Name => {
                written = unquoted(last.text);
                start = last.range.start;
                let closing = last.text.chars().next().and_then(closing_quote);
                if let Some(closing) = closing {
                    // A name that is complete already.
                    if last.text.len() > 1 && last.text.ends_with(closing) {
                        return None;
                    }
                    // The editor writes the closing quote with the opening one.
                    if below.starts_with(closing) {
                        end += closing.len_utf8();
                    }
                }
            }
            Part::Sign => before.push(last),
            // Inside or right behind a text, a comment or a number.
            Part::Text | Part::Comment | Part::Value | Part::Cut => return None,
        }
    }
    let after = tokens(script.get(end..)?);
    let after = after.into_iter();
    let after: Vec<_> = after.filter(|token| token.part != Part::Comment).collect();
    before.retain(|token| token.part != Part::Comment);
    let found = |names| {
        Some(WantedNames {
            range: start..end,
            written: written.clone(),
            names,
        })
    };

    let statement = around(&before, &after, dialect);
    let named = named(&statement);
    let (last, rest) = before.split_last()?;
    if last.is_sign(".") {
        let qualifier = rest.last().filter(|token| is_name(token))?;
        let is_longer = rest.len() > 1 && rest.get(rest.len() - 2).is_some_and(|t| t.is_sign("."));
        let qualifier = unquoted(qualifier.text);
        let same = |name: &str| name.to_lowercase() == qualifier.to_lowercase();
        let tables: Vec<_> = named
            .iter()
            .filter(|named| match &named.alias {
                Some(alias) => same(alias),
                None => same(&named.table.name),
            })
            .map(|named| named.table.clone())
            .collect();
        return if !tables.is_empty() {
            found(Names::Columns(tables))
        } else if is_longer {
            None
        } else {
            found(Names::Tables {
                schema: Some(qualifier),
            })
        };
    }
    let wants_table = last.is_one_of(BEFORE_TABLE) || (last.is_sign(",") && in_from_list(rest));
    if wants_table {
        return found(Names::Tables { schema: None });
    }
    let wants_value = match last.part {
        Part::Word => last.is_one_of(BEFORE_VALUE),
        // `SELECT *` is complete, and `a * ` is not.
        Part::Sign if last.text == "*" => !rest
            .last()
            .is_none_or(|token| token.part == Part::Sign || token.is_one_of(BEFORE_VALUE)),
        Part::Sign => !last.closes() && !last.is_end(),
        _ => false,
    };
    let mut tables: Vec<Table> = Vec::new();
    for Named { table, .. } in named {
        if !tables.contains(&table) {
            tables.push(table);
        }
    }
    (wants_value && !tables.is_empty()).then_some(())?;
    found(Names::Columns(tables))
}

fn is_name(token: &Token) -> bool {
    matches!(token.part, Part::Word | Part::Name)
}

fn closing_quote(opening: char) -> Option<char> {
    Some(match opening {
        '[' => ']',
        '"' | '`' => opening,
        _ => return None,
    })
}

fn unquoted(text: &str) -> String {
    let first = text.chars().next();
    let Some((opening, closing)) = first.and_then(|first| Some((first, closing_quote(first)?)))
    else {
        return text.to_owned();
    };
    let inner = text.strip_prefix(opening).unwrap_or(text);
    let inner = inner.strip_suffix(closing).unwrap_or(inner);
    inner.replace(&format!("{closing}{closing}"), &closing.to_string())
}

/// The tokens of the statement that the cursor is in, on both sides of it.
fn around<'a>(before: &[Token<'a>], after: &[Token<'a>], dialect: Dialect) -> Vec<Token<'a>> {
    let begins = |tokens: &[Token], index: usize| {
        let Some(token) = tokens.get(index).filter(|_| dialect.loose) else {
            return false;
        };
        let before = index.checked_sub(1).and_then(|before| tokens.get(before));
        let joins = ["ALL", "EXCEPT", "INTERSECT", "UNION"];
        let goes_on = before.is_some_and(|before| {
            before.is_one_of(&joins) || before.opens() || before.is_sign(".") || before.is_sign(",")
        });
        token.is_one_of(STATEMENTS) && !token.is_one_of(&["ELSE", "END", "SET"]) && !goes_on
    };
    // A query in brackets is part of the statement around it, in both directions.
    let mut depth = 0_i32;
    let mut start = 0;
    for (index, token) in before.iter().enumerate().rev() {
        if token.closes() {
            depth += 1;
        } else if token.opens() {
            depth -= 1;
        }
        if token.is_end() {
            start = index + 1;
            break;
        }
        if depth == 0 && begins(before, index) {
            start = index;
            break;
        }
    }
    let mut inside = Inside::default();
    let mut end = after.len();
    for (index, token) in after.iter().enumerate() {
        if token.is_end() || (inside.is_top() && index > 0 && begins(after, index)) {
            end = index;
            break;
        }
        // The bracket around the cursor closes outside of this.
        inside.enter(token);
    }
    let before = before.get(start..).unwrap_or_default();
    let after = after.get(..end).unwrap_or_default();
    [before, after].concat()
}

/// The tables behind `FROM`, `JOIN`, `INTO` and `UPDATE`.
fn named(statement: &[Token]) -> Vec<Named> {
    let mut found = Vec::new();
    let mut tokens = statement.iter().peekable();
    while let Some(token) = tokens.next() {
        if !token.is_one_of(&["FROM", "INTO", "JOIN", "UPDATE"]) {
            continue;
        }
        loop {
            let mut path = Vec::new();
            let mut is_open = false;
            while let Some(part) =
                tokens.next_if(|token| is_name(token) && !token.is_one_of(AFTER_TABLE))
            {
                path.push(unquoted(part.text));
                is_open = tokens.next_if(|token| token.is_sign(".")).is_some();
                if !is_open {
                    break;
                }
            }
            // Of `sales.` the table is not written yet.
            let Some(name) = path.pop().filter(|_| !is_open) else {
                break;
            };
            let has_as = tokens.next_if(|token| token.is("AS")).is_some();
            let alias = tokens.next_if(|token| {
                is_name(token)
                    && (has_as || !token.is_one_of(AFTER_TABLE))
                    && !token.is_one_of(&["FROM", "INTO", "UPDATE"])
            });
            found.push(Named {
                table: Table {
                    schema: path.pop(),
                    name,
                },
                alias: alias.map(|alias| unquoted(alias.text)),
            });
            if !token.is("FROM") || tokens.next_if(|token| token.is_sign(",")).is_none() {
                break;
            }
        }
    }
    found
}

/// Whether a comma behind these tokens separates tables.
fn in_from_list(before: &[Token]) -> bool {
    let mut depth = 0_usize;
    for token in before.iter().rev() {
        if token.closes() {
            depth += 1;
        } else if token.opens() {
            if depth == 0 {
                return false;
            }
            depth -= 1;
        } else if depth == 0 {
            if token.is("FROM") {
                return true;
            }
            if token.is_end() || token.is_one_of(BEFORE_VALUE) || token.is_one_of(AFTER_TABLE) {
                return false;
            }
        }
    }
    false
}

/// A name as a query has to write it, without quotes where that is possible.
pub(crate) fn quoted(
    name: &str,
    is_plain: impl Fn(char) -> bool,
    keywords: &[&[&str]],
    (opening, closing): (char, char),
) -> String {
    let upper = name.to_ascii_uppercase();
    let is_keyword = keywords
        .iter()
        .any(|list| list.binary_search(&upper.as_str()).is_ok());
    let first = name.chars().next();
    let starts_well = first.is_some_and(|first| is_plain(first) && !first.is_ascii_digit());
    if starts_well && name.chars().all(is_plain) && !is_keyword {
        return name.to_owned();
    }
    let inner = name.replace(closing, &format!("{closing}{closing}"));
    format!("{opening}{inner}{closing}")
}
