//! Finds `UPDATE` and `DELETE` without a `WHERE`.

use timora_core::Unconditional;

use super::{Dialect, Inside, Part, STATEMENTS, Token, begins_change, end_of_routine};

/// In doubt it finds one too many, because that only asks the user. It does not look
/// into text that the server runs as a statement, as `EXEC ('…')` does.
pub(crate) fn find(script: &str, tokens: &[Token], dialect: Dialect) -> Vec<Unconditional> {
    let tokens: Vec<_> = tokens
        .iter()
        .filter(|token| token.part != Part::Comment)
        .cloned()
        .collect();
    let mut found = Vec::new();
    let mut index = 0;
    while let Some(token) = tokens.get(index) {
        if let Some(end) = end_of_routine(&tokens, index, dialect) {
            index = end.max(index + 1);
            continue;
        }
        index += 1;
        if token.is("INSERT") || !begins_change(&tokens, index - 1) {
            continue;
        }
        let rest = tokens.get(index..).unwrap_or_default();
        let deletes = token.is("DELETE");
        if has_condition(rest, deletes, dialect) {
            continue;
        }
        let above = script
            .as_bytes()
            .get(..token.range.start)
            .unwrap_or_default();
        let breaks = above.iter().filter(|byte| **byte == b'\n').count();
        found.push(Unconditional {
            deletes,
            table: table(rest),
            line: u32::try_from(breaks + 1).unwrap_or(u32::MAX),
        });
    }
    found
}

/// Looks at what follows the verb. An `UPDATE` without `SET` is something else, such as
/// `UPDATE STATISTICS`.
fn has_condition(rest: &[Token], deletes: bool, dialect: Dialect) -> bool {
    let mut inside = Inside::default();
    let mut has_set = false;
    for (index, token) in rest.iter().enumerate() {
        let after_dot = index > 0 && rest.get(index - 1).is_some_and(|token| token.is_sign("."));
        if inside.is_top() && !after_dot {
            if token.is("WHERE") {
                return true;
            }
            let is_own_set = token.is("SET") && !deletes && !has_set;
            has_set |= is_own_set;
            if dialect.loose && !is_own_set && token.is_one_of(STATEMENTS) {
                break;
            }
        }
        if !inside.enter(token) {
            break;
        }
    }
    !deletes && !has_set
}

/// The name of the table as it is written.
fn table(rest: &[Token]) -> String {
    let skipped = [
        "FROM",
        "IGNORE",
        "LOW_PRIORITY",
        "ONLY",
        "OR",
        "PERCENT",
        "QUICK",
        "ABORT",
        "FAIL",
        "REPLACE",
        "ROLLBACK",
    ];
    let mut tokens = rest.iter().peekable();
    while let Some(token) = tokens.next_if(|token| token.is_one_of(&skipped) || token.is("TOP")) {
        if token.is("TOP") {
            // A number, also in brackets.
            tokens.next_if(|token| token.is_sign("("));
            tokens.next_if(|token| matches!(token.part, Part::Value | Part::Word));
            tokens.next_if(|token| token.is_sign(")"));
        }
    }
    let mut name = String::new();
    while let Some(token) = tokens.next() {
        if !matches!(token.part, Part::Name | Part::Word) {
            break;
        }
        name.push_str(token.text);
        match tokens.next_if(|token| token.is_sign(".")) {
            Some(_) => name.push('.'),
            None => break,
        }
    }
    name
}
