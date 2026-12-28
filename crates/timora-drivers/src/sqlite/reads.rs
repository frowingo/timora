//! Tells whether running a script a second time is certain to change nothing.
//!
//! A wrong yes could change data twice, a wrong no only asks the user.

use super::scanner::{Piece, State};

/// A statement that begins with one of `SELECT`, `VALUES` and `WITH` can change something
/// only through these words after a `WITH`. SQLite has no functions that write, and
/// Timora adds none.
const CHANGES: &[&str] = &["DELETE", "INSERT", "REPLACE", "UPDATE"];

pub(super) fn only_reads(script: &str) -> bool {
    let mut starts = true;
    let mut statements = 0;
    let mut reads = true;
    let mut pieces = Vec::new();
    let end = State::Code.scan(script, |piece, range| {
        if piece != Piece::Comment {
            pieces.push((piece, script.get(range).unwrap_or_default()));
        }
    });
    for (index, (piece, text)) in pieces.iter().enumerate() {
        if *text == ";" {
            starts = true;
            continue;
        }
        let is_in = |words: &[&str]| words.iter().any(|word| text.eq_ignore_ascii_case(word));
        if starts {
            statements += 1;
            reads &= *piece == Piece::Word && is_in(&["SELECT", "VALUES", "WITH"]);
            starts = false;
        }
        // `replace(…)` is also a function.
        let is_call = pieces.get(index + 1).is_some_and(|(_, next)| *next == "(");
        let replaces = text.eq_ignore_ascii_case("REPLACE");
        reads &= *piece != Piece::Word || !is_in(CHANGES) || replaces && is_call;
    }
    reads && statements > 0 && end == State::Code
}

#[cfg(test)]
mod tests {
    use super::only_reads;

    #[test]
    fn plain_queries_only_read() {
        for script in [
            "SELECT * FROM orders",
            "select [into], \"delete\", `update`, 'DROP TABLE a' from a -- DELETE",
            "/* DELETE */ SELECT 1; VALUES (1), (2);\n",
            "WITH a (x) AS (SELECT 1) SELECT replace(x, 'a', 'b') FROM a",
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
            "SELECT 1 /* a /* b */; DELETE FROM a /* */",
            "WITH a AS (SELECT 1) DELETE FROM b",
            "WITH a AS (SELECT 1) REPLACE INTO b SELECT * FROM a",
            "PRAGMA user_version = 1",
            "ATTACH 'a.db' AS a",
            "EXPLAIN SELECT 1",
            "BEGIN; SELECT 1",
            "SELECT 'open",
            "SELECT 1 /* open",
        ] {
            assert!(!only_reads(script), "{script}");
        }
    }
}
