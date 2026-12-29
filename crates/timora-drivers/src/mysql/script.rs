//! Splits what the user wrote into the statements that are sent one by one.
//!
//! The server could split it as well, but it does not say to which statement an error
//! belongs, and it does not know `DELIMITER`, which is a command of the `mysql` program.

use super::{
    reads,
    scanner::{Piece, State},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Statement<'a> {
    pub text: &'a str,
    /// The line it begins on, starting at 1.
    pub line: u32,
    /// What it does to rows, such as `inserted`.
    pub verb: Option<&'static str>,
    /// For a whole database the server counts its tables, and 1 for a new one.
    pub counts_rows: bool,
    /// It is certain to change nothing, so it can be stopped at the row limit.
    pub only_reads: bool,
    /// It can make another database the current one.
    pub moves: bool,
    /// Others can follow in the same text. See [`is_program`].
    pub is_open: bool,
}

pub(super) fn split(script: &str) -> Vec<Statement<'_>> {
    let mut statements = Vec::new();
    let mut state = State::Code;
    let mut delimiter = ";";
    let mut index = 0;
    // The current statement: where it begins and its words so far.
    let mut start = None;
    let mut words: Vec<&str> = Vec::new();
    let mut is_open = false;
    loop {
        let before = state;
        let Some((piece, range)) = state.next(script, index) else {
            break;
        };
        let text = script.get(range.clone()).unwrap_or_default();
        if before == State::Code && !matches!(piece, Piece::Text | Piece::Name | Piece::Comment) {
            // It can also stand at the end of a word, as in `END$$`.
            let rest = script.get(range.start..).unwrap_or_default();
            let place = match rest.starts_with(delimiter) {
                true => Some(0),
                false => text.find(delimiter),
            };
            if let Some(place) = place.filter(|_| !is_open || delimiter != ";") {
                let end = range.start + place;
                if place > 0 {
                    start.get_or_insert(range.start);
                }
                if let Some(start) = start.take() {
                    // The server splits it at every semicolon.
                    let text = script.get(start..end).unwrap_or_default();
                    let is_open = delimiter != ";" && text.contains(';');
                    statements.push(statement(script, start, end, is_open));
                }
                words.clear();
                is_open = false;
                index = end + delimiter.len();
                continue;
            }
        }
        let is_first = start.is_none();
        if piece == Piece::Comment && !is_code(text) {
            index = range.end;
            continue;
        }
        if piece == Piece::Word && text.eq_ignore_ascii_case("DELIMITER") && (is_first || is_open) {
            let rest = script.get(range.end..).unwrap_or_default();
            let line = rest.lines().next().unwrap_or_default();
            if let Some(new) = line.split_whitespace().next() {
                if let Some(start) = start.take() {
                    statements.push(statement(script, start, range.start, true));
                }
                words.clear();
                is_open = false;
                delimiter = new;
                index = range.end + line.len();
                continue;
            }
        }
        start.get_or_insert(range.start);
        if piece == Piece::Word && !is_open && words.len() < 8 {
            words.push(text);
            is_open = is_program(&words);
        }
        index = range.end;
    }
    if let Some(start) = start {
        statements.push(statement(script, start, script.len(), is_open));
    }
    statements
}

/// Whether a statement defines a procedure or something like it. Its body can have
/// statements of its own, and only the server knows where it ends. So with the usual
/// delimiter everything after it stays together, and the server splits it.
fn is_program(words: &[&str]) -> bool {
    let is = |word: &&str, name: &str| word.eq_ignore_ascii_case(name);
    let Some((first, rest)) = words.split_first() else {
        return false;
    };
    // A block without a name, which only MariaDB has.
    if is(first, "BEGIN") {
        return rest.first().is_some_and(|word| is(word, "NOT"));
    }
    if !is(first, "CREATE") && !is(first, "ALTER") {
        return false;
    }
    let kinds = ["EVENT", "FUNCTION", "PACKAGE", "PROCEDURE", "TRIGGER"];
    // What may stand before it.
    let skipped = ["AGGREGATE", "CURRENT_USER", "DEFINER", "OR", "REPLACE"];
    let mut rest = rest
        .iter()
        .skip_while(|word| skipped.iter().any(|name| is(word, name)));
    // The name of the definer is a word if it has no quotes. `TABLE event` is not meant.
    let after = [rest.next(), rest.next()];
    let has_definer = words.iter().any(|word| is(word, "DEFINER"));
    let looked_at = if has_definer { 2 } else { 1 };
    let mut looked_at = after.into_iter().take(looked_at).flatten();
    looked_at.any(|word| kinds.iter().any(|kind| is(word, kind)))
}

/// `/*!50003 … */` is a comment only for other databases, and `/*M!` for all but MariaDB.
pub(super) fn is_code(comment: &str) -> bool {
    comment.starts_with("/*!") || comment.starts_with("/*M!")
}

fn is_one_of(word: &str, names: &[&str]) -> bool {
    names.iter().any(|name| word.eq_ignore_ascii_case(name))
}

fn statement(script: &str, start: usize, end: usize, is_open: bool) -> Statement<'_> {
    let text = script.get(start..end).unwrap_or_default().trim_end();
    let mut words = Vec::new();
    State::Code.scan(text, |piece, range| {
        if piece == Piece::Word {
            words.push(text.get(range).unwrap_or_default());
        }
    });
    let has = |name: &str| words.iter().any(|word| word.eq_ignore_ascii_case(name));
    let verb = words.iter().find_map(|word| {
        Some(match word.to_ascii_uppercase().as_str() {
            "INSERT" if !has("DUPLICATE") => "inserted",
            "UPDATE" => "updated",
            "DELETE" => "deleted",
            "INSERT" | "REPLACE" => "affected",
            _ => return None,
        })
    });
    let begins = |names: &[&str]| words.first().is_some_and(|word| is_one_of(word, names));
    let changes_rows = begins(&["INSERT", "REPLACE", "UPDATE", "DELETE", "WITH"]);
    let breaks = script.as_bytes().get(..start).unwrap_or_default();
    let breaks = breaks.iter().filter(|byte| **byte == b'\n').count();
    Statement {
        text,
        line: u32::try_from(breaks + 1).unwrap_or(u32::MAX),
        counts_rows: !words
            .get(1)
            .is_some_and(|word| is_one_of(word, &["DATABASE", "SCHEMA"])),
        verb: verb.filter(|_| changes_rows && !is_open),
        only_reads: !is_open && reads::only_reads(text),
        moves: is_open || begins(&["USE", "DROP"]),
        is_open,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(script: &str) -> Vec<&str> {
        let statements = split(script).into_iter();
        statements.map(|statement| statement.text).collect()
    }

    #[test]
    fn statements_end_at_a_semicolon_outside_of_text_and_comments() {
        assert_eq!(
            texts(
                "SELECT ';', \";\", `;` /* ; */ -- ;\n, 1 # ;\n;; -- nothing\n\
                 SELECT 'it''s; \\'; ' ; /* a */ SELECT 1--1;"
            ),
            [
                "SELECT ';', \";\", `;` /* ; */ -- ;\n, 1 # ;",
                "SELECT 'it''s; \\'; '",
                "SELECT 1--1",
            ]
        );
        assert_eq!(texts(" -- nothing\n;"), [""; 0]);
        assert_eq!(texts("SELECT 'open; SELECT 1"), ["SELECT 'open; SELECT 1"]);
        // What is code for MySQL is sent.
        assert_eq!(texts("/*!40101 SET a = 1 */;"), ["/*!40101 SET a = 1 */"]);
    }

    #[test]
    fn the_delimiter_can_be_changed() {
        let script = "SELECT 1;\ndelimiter $$\nCREATE PROCEDURE a() BEGIN SELECT 1; END$$\n\
                      SELECT 2 $$\nDELIMITER ;\nSELECT 3; SELECT 4";
        assert_eq!(
            texts(script),
            [
                "SELECT 1",
                "CREATE PROCEDURE a() BEGIN SELECT 1; END",
                "SELECT 2",
                "SELECT 3",
                "SELECT 4"
            ]
        );
        let lines: Vec<_> = split(script).iter().map(|part| part.line).collect();
        assert_eq!(lines, [1, 3, 4, 6, 6]);
        assert_eq!(
            texts("DELIMITER //\nSELECT 4 / 2 // SELECT 1;//"),
            ["SELECT 4 / 2", "SELECT 1;"]
        );
    }

    #[test]
    fn a_program_and_what_follows_stay_together() {
        for script in [
            "CREATE PROCEDURE a() BEGIN SELECT 1; SELECT 2; END; CALL a()",
            "CREATE DEFINER=`a`@`b` TRIGGER t BEFORE INSERT ON a FOR EACH ROW BEGIN SET @a = 1; END",
            "CREATE DEFINER = root@localhost FUNCTION f() RETURNS int RETURN 1; SELECT f()",
            "CREATE OR REPLACE PROCEDURE a() SELECT 1; SELECT 2",
            "ALTER EVENT e DO BEGIN SELECT 1; END",
            "BEGIN NOT ATOMIC SELECT 1; END",
        ] {
            assert_eq!(texts(script), [script]);
            assert!(split(script)[0].is_open);
        }
        for script in [
            "CREATE TABLE event (function int); SELECT 1",
            "CREATE TABLE a (event int, `trigger` int); SELECT 1",
            "BEGIN; SELECT 1",
            "DROP PROCEDURE a; SELECT 1",
        ] {
            assert_eq!(texts(script).len(), 2, "{script}");
        }
    }

    #[test]
    fn knows_what_a_statement_does() {
        for (script, verb, moves) in [
            ("insert into a values (1)", Some("inserted"), false),
            (
                "INSERT INTO a VALUES (1) ON DUPLICATE KEY UPDATE b = 1",
                Some("affected"),
                false,
            ),
            ("REPLACE INTO a VALUES (1)", Some("affected"), false),
            ("WITH a AS (SELECT 1) DELETE FROM b", Some("deleted"), false),
            ("CREATE TABLE a (b int) ON UPDATE", None, false),
            ("SELECT 1 FOR UPDATE", None, false),
            ("USE a", None, true),
            ("DROP DATABASE a", None, true),
        ] {
            let statement = &split(script)[0];
            assert_eq!((statement.verb, statement.moves), (verb, moves), "{script}");
        }
    }
}
