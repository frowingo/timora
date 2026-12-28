//! Splits a script into its statements.
//!
//! The server can take a whole script at once, but then it runs in one transaction,
//! in which some statements are not allowed, and nobody learns the types of the
//! results. So Timora sends one statement at a time, as `psql` does.

use super::scanner::{Piece, State};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Statement<'a> {
    /// Without the semicolon.
    pub text: &'a str,
    /// Lines of the script above it.
    pub lines_above: u32,
    /// The first word in capitals.
    first: String,
    /// What it does, which is not its first word after `WITH`.
    verb: Option<Verb>,
    has_returning: bool,
    /// `COPY` that wants to read from the client or write to it.
    pub copies_to_client: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verb {
    Select,
    Insert,
    Update,
    Delete,
    Merge,
}

impl Verb {
    fn of(word: &str) -> Option<Self> {
        Some(match word {
            "SELECT" | "VALUES" | "TABLE" => Self::Select,
            "INSERT" => Self::Insert,
            "UPDATE" => Self::Update,
            "DELETE" => Self::Delete,
            "MERGE" => Self::Merge,
            _ => return None,
        })
    }

    /// What happened to the rows, for statements that change some.
    pub fn done(self) -> Option<&'static str> {
        Some(match self {
            Self::Select => return None,
            Self::Insert => "inserted",
            Self::Update => "updated",
            Self::Delete => "deleted",
            Self::Merge => "changed",
        })
    }
}

impl Statement<'_> {
    pub fn verb(&self) -> Option<Verb> {
        self.verb
    }

    /// Whether to ask for the types of its columns. A wrong no only shows the
    /// values as text.
    pub fn may_return_rows(&self) -> bool {
        match self.verb {
            Some(Verb::Select) => true,
            Some(_) => self.has_returning,
            None => matches!(
                self.first.as_str(),
                "" | "CALL" | "EXECUTE" | "EXPLAIN" | "FETCH" | "SHOW"
            ),
        }
    }
}

pub(super) fn split(script: &str) -> Vec<Statement<'_>> {
    let mut statements = Vec::new();
    let mut building = Building::default();
    let (mut start, mut lines, mut counted) = (0, 0, 0);
    let mut finish = |building: Building, start: usize, end: usize| {
        let part = script.get(start..end).unwrap_or_default();
        if building.pieces == 0 {
            return;
        }
        let text = part.trim_start();
        let begin = start + (part.len() - text.len());
        let above = script.get(counted..begin).unwrap_or_default();
        lines += above.bytes().filter(|byte| *byte == b'\n').count();
        counted = begin;
        statements.push(building.finish(text.trim_end(), u32::try_from(lines).unwrap_or(u32::MAX)));
    };
    State::Code.scan(script, |piece, range| {
        let text = script.get(range.clone()).unwrap_or_default();
        if piece == Piece::Sign && text == ";" && building.can_end() {
            finish(std::mem::take(&mut building), start, range.start);
            start = range.end;
        } else {
            building.add(piece, text);
        }
    });
    finish(building, start, script.len());
    statements
}

/// What is known so far about a statement.
#[derive(Default)]
struct Building {
    /// Without comments.
    pieces: usize,
    /// The first words, to know a function or procedure.
    words: Vec<String>,
    brackets: usize,
    /// Inside of `BEGIN ATOMIC … END`, whose statements have semicolons too.
    blocks: usize,
    verb: Option<Verb>,
    has_returning: bool,
    copies_to_client: bool,
}

impl Building {
    fn can_end(&self) -> bool {
        self.brackets == 0 && self.blocks == 0
    }

    fn add(&mut self, piece: Piece, text: &str) {
        if piece == Piece::Comment {
            return;
        }
        self.pieces += 1;
        match (piece, text) {
            (Piece::Sign, "(") => self.brackets += 1,
            (Piece::Sign, ")") => self.brackets = self.brackets.saturating_sub(1),
            (Piece::Word, _) => self.add_word(text.to_ascii_uppercase()),
            _ => {}
        }
        if self.pieces == 1 && piece != Piece::Word {
            // Such as `(SELECT 1)`.
            self.words.push(String::new());
        }
    }

    fn add_word(&mut self, word: String) {
        let is_first = self.pieces == 1;
        let first = self.words.first().map_or("", String::as_str);
        match word.as_str() {
            "RETURNING" => self.has_returning = true,
            "STDIN" | "STDOUT" if first == "COPY" && self.brackets == 0 => {
                self.copies_to_client = true;
            }
            "BEGIN" | "CASE" | "END" if self.creates_routine() => match word.as_str() {
                "BEGIN" => self.blocks += 1,
                "CASE" if self.blocks > 0 => self.blocks += 1,
                "END" => self.blocks = self.blocks.saturating_sub(1),
                _ => {}
            },
            _ => {}
        }
        if self.verb.is_none() && self.brackets == 0 && (is_first || first == "WITH") {
            self.verb = Verb::of(&word);
        }
        if self.words.len() < 4 {
            self.words.push(word);
        }
    }

    fn creates_routine(&self) -> bool {
        let words: Vec<_> = self.words.iter().map(String::as_str).collect();
        matches!(
            words.as_slice(),
            ["CREATE", "FUNCTION" | "PROCEDURE", ..]
                | ["CREATE", "OR", "REPLACE", "FUNCTION" | "PROCEDURE", ..]
        )
    }

    fn finish(self, text: &str, lines_above: u32) -> Statement<'_> {
        Statement {
            text,
            lines_above,
            first: self.words.into_iter().next().unwrap_or_default(),
            verb: self.verb,
            has_returning: self.has_returning,
            copies_to_client: self.copies_to_client,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(script: &str) -> Vec<&str> {
        split(script).iter().map(|found| found.text).collect()
    }

    #[test]
    fn semicolons_end_statements_only_in_code() {
        for (script, expected) in [
            ("", vec![]),
            (" ;; -- nothing\n /* ; */ ;", vec![]),
            ("SELECT 1", vec!["SELECT 1"]),
            (
                "SELECT ';' ; SELECT \";\";",
                vec!["SELECT ';'", "SELECT \";\""],
            ),
            (
                "DO $$BEGIN NULL; END$$; SELECT 1 -- a;b",
                vec!["DO $$BEGIN NULL; END$$", "SELECT 1 -- a;b"],
            ),
            (
                "CREATE RULE r AS ON INSERT TO a DO (SELECT 1; SELECT 2); SELECT 3",
                vec![
                    "CREATE RULE r AS ON INSERT TO a DO (SELECT 1; SELECT 2)",
                    "SELECT 3",
                ],
            ),
            (
                "CREATE OR REPLACE FUNCTION f() RETURNS int BEGIN ATOMIC \
                 SELECT CASE WHEN true THEN 1 END; SELECT 2; END; SELECT 3",
                vec![
                    "CREATE OR REPLACE FUNCTION f() RETURNS int BEGIN ATOMIC \
                     SELECT CASE WHEN true THEN 1 END; SELECT 2; END",
                    "SELECT 3",
                ],
            ),
            (
                "BEGIN; UPDATE a SET b = 1; END",
                vec!["BEGIN", "UPDATE a SET b = 1", "END"],
            ),
        ] {
            assert_eq!(texts(script), expected, "{script}");
        }
    }

    #[test]
    fn lines_are_counted_from_the_start_of_the_script() {
        let script = "SELECT 1;\n\n-- why\nSELECT 2; SELECT\n3;\r\nSELECT 4";
        let lines: Vec<_> = split(script).iter().map(|it| it.lines_above).collect();
        assert_eq!(lines, [0, 2, 3, 5]);
    }

    #[test]
    fn knows_what_a_statement_does() {
        for (script, verb, rows) in [
            ("select 1", Some(Verb::Select), true),
            ("(select 1)", None, true),
            ("insert into a values (1)", Some(Verb::Insert), false),
            ("DELETE FROM a RETURNING *", Some(Verb::Delete), true),
            (
                "WITH x AS (SELECT 1) UPDATE a SET b = 1",
                Some(Verb::Update),
                false,
            ),
            ("EXPLAIN DELETE FROM a", None, true),
            ("CREATE TABLE a AS SELECT 1", None, false),
        ] {
            let statements = split(script);
            assert_eq!(statements[0].verb(), verb, "{script}");
            assert_eq!(statements[0].may_return_rows(), rows, "{script}");
        }
        assert!(split("COPY a FROM stdin")[0].copies_to_client);
        assert!(!split("COPY a FROM '/stdin'")[0].copies_to_client);
    }
}
