//! Splits a script at `GO`, which is a command of Microsoft's tools and not
//! part of T-SQL: the server reports an error when it sees one.

use super::scanner::State;

/// The text between two separators.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Batch<'a> {
    pub text: &'a str,
    /// Lines of the script above `text`.
    pub lines_above: u32,
    /// How often to run it, from `GO 5`.
    pub repeat: u32,
}

/// Leaves out batches without any text.
pub(super) fn split(script: &str) -> Vec<Batch<'_>> {
    let mut batches = Vec::new();
    let mut state = State::Code;
    let (mut start, mut lines_above, mut end) = (0, 0, 0);
    for (line, number) in script.split_inclusive('\n').zip(1..) {
        match separator(line).filter(|_| state == State::Code) {
            Some(repeat) => {
                batches.push(Batch {
                    text: &script[start..end],
                    lines_above,
                    repeat,
                });
                start = end + line.len();
                lines_above = number;
            }
            None => state = state.after(line),
        }
        end += line.len();
    }
    batches.push(Batch {
        text: &script[start..],
        lines_above,
        repeat: 1,
    });
    batches.retain(|batch| !batch.text.trim().is_empty());
    batches
}

/// How often to run the batch above this line, if the line ends one.
pub(super) fn separator(line: &str) -> Option<u32> {
    let command = line.split("--").next().unwrap_or_default();
    let mut words = command.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("go") {
        return None;
    }
    let repeat = words.next().map_or(Some(1), |count| count.parse().ok())?;
    words.next().is_none().then_some(repeat)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(script: &str) -> Vec<(&str, u32, u32)> {
        split(script)
            .iter()
            .map(|batch| (batch.text.trim(), batch.lines_above, batch.repeat))
            .collect()
    }

    #[test]
    fn a_script_is_split_at_lines_with_only_go() {
        assert_eq!(texts("SELECT 1"), [("SELECT 1", 0, 1)]);
        assert_eq!(
            texts("a\nGO\nb\r\n  go 5 -- again\r\n\r\nc\nGo"),
            [("a", 0, 1), ("b", 2, 5), ("c", 4, 1)]
        );
        // Empty batches are left out.
        assert_eq!(texts("GO\nGO\n\nGO\na\nGO\n"), [("a", 4, 1)]);
        assert_eq!(texts("a\nGO 0\nb"), [("a", 0, 0), ("b", 2, 1)]);
    }

    #[test]
    fn other_lines_with_go_are_left_alone() {
        for script in [
            "a\nGOTO done\nb",
            "a\nGO five\nb",
            "a\nGO 1 2\nb",
            "a\nGO -1\nb",
            "a\nSELECT 1 GO\nb",
            "a\n-- GO\nb",
            "a\nGO;\nb",
        ] {
            assert_eq!(texts(script), [(script, 0, 1)]);
        }
    }

    #[test]
    fn go_inside_text_names_and_comments_is_left_alone() {
        for (open, close) in [
            ("'", "'"),
            ("'it''s", "'"),
            ("\"", "\""),
            ("\"it's", "\""),
            ("[", "]"),
            ("[a]]b'", "]"),
            ("/*", "*/"),
            ("/* /* */ '", "*/"),
            ("/* -- ", "*/"),
        ] {
            let inside = format!("{open}\nGO\n{close}");
            let script = format!("{inside}\nGO\nb");
            assert_eq!(texts(&script), [(&*inside, 0, 1), ("b", 4, 1)], "{script}");
        }
        // These do not open anything.
        for line in ["-- it's", "-- /*", "'/*'", "[']", "'a' /* ' */", "/**/"] {
            let script = format!("{line}\nGO\nb");
            assert_eq!(texts(&script), [(line, 0, 1), ("b", 2, 1)], "{script}");
        }
    }
}
