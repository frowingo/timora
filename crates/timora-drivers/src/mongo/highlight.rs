//! Colours for shell syntax.

use std::ops::Range;

use timora_core::{Highlighter, LineState, TokenKind};

use super::scanner::{Piece, Scanner, State};

pub(super) struct Shell;

impl Highlighter for Shell {
    fn after_line(&self, line: &str, start: LineState) -> LineState {
        let mut scanner = Scanner::new(line, decode(start));
        scanner.by_ref().for_each(drop);
        LineState(match scanner.state() {
            State::Code => 0,
            State::Comment => 1,
            State::Template => 2,
        })
    }

    fn tokens(&self, line: &str, start: LineState, found: &mut dyn FnMut(Range<usize>, TokenKind)) {
        for scanned in Scanner::new(line, decode(start)) {
            let range = scanned.start..scanned.end;
            let kind = match scanned.piece {
                Piece::Comment => TokenKind::Comment,
                Piece::Text | Piece::Regex => TokenKind::Text,
                Piece::Number => TokenKind::Number,
                Piece::Word => match &line[range.clone()] {
                    "true" | "false" | "null" | "undefined" | "new" | "NaN" | "Infinity" => {
                        TokenKind::Keyword
                    }
                    // An operator such as `$gt`.
                    word if word.starts_with('$') => TokenKind::Variable,
                    _ if line[range.end..].trim_start().starts_with('(') => TokenKind::Function,
                    _ => continue,
                },
                Piece::Space | Piece::Sign => continue,
            };
            found(range, kind);
        }
    }
}

fn decode(state: LineState) -> State {
    match state.0 {
        1 => State::Comment,
        2 => State::Template,
        _ => State::Code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colours(script: &str) -> Vec<String> {
        let mut state = LineState::default();
        let mut parts = Vec::new();
        for line in script.lines() {
            Shell.tokens(line, state, &mut |range, kind| {
                parts.push(format!("{kind:?}:{}", &line[range]));
            });
            state = Shell.after_line(line, state);
        }
        parts
    }

    #[test]
    fn colours_a_query() {
        assert_eq!(
            colours("db.orders.find({ $gt: 1.5e-3, a: /b\\/[/]'/i, c: 'd', e: null }) // f"),
            [
                "Function:find",
                "Variable:$gt",
                "Number:1.5e-3",
                "Text:/b\\/[/]'/i",
                "Text:'d'",
                "Keyword:null",
                "Comment:// f",
            ]
        );
    }

    #[test]
    fn comments_and_templates_go_on_but_quotes_do_not() {
        assert_eq!(
            colours("/* a\nb */ 1 'c\n2 `d\ne` 3"),
            [
                "Comment:/* a",
                "Comment:b */",
                "Number:1",
                "Text:'c",
                "Number:2",
                "Text:`d",
                "Text:e`",
                "Number:3",
            ]
        );
    }

    #[test]
    fn any_text_can_be_coloured() {
        let signs = [
            "'", "\"", "`", "/", "*", "\\", "[", "]", "é", "€", "$", ".", "1", "e", "-", " ",
        ];
        for a in signs {
            for b in signs {
                for c in signs {
                    let line = format!("{a}{b}{c}{a}");
                    for start in 0..3 {
                        let mut end = 0;
                        Shell.tokens(&line, LineState(start), &mut |range, _| {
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
