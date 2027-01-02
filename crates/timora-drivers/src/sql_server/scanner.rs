//! Tells text, names and comments of a script apart from its code.

use std::ops::Range;

use crate::sql::{self, Part, Token};

use super::batches;

/// What the scanner is inside of at the start of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Code,
    /// Between two of these characters: `'` or `"`.
    Quoted(u8),
    /// A name in square brackets.
    Bracketed,
    /// A comment, which can contain others.
    Comment(u32),
}

/// A part of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Piece {
    /// Also with the `N` in front of it. A doubled quote ends one and begins
    /// the next.
    Text,
    /// A name in brackets or double quotes.
    Name,
    Comment,
    /// A keyword, a name, a `@variable` or a `#table`.
    Word,
    Number,
    /// One character that is none of the above, and no space.
    Sign,
}

impl State {
    pub fn after(self, line: &str) -> Self {
        self.scan(line, |_, _| {})
    }

    /// Reports the pieces of a line and returns the state after it.
    pub fn scan(mut self, line: &str, mut found: impl FnMut(Piece, Range<usize>)) -> Self {
        // Everything that matters is ASCII, which never occurs inside of
        // another character.
        let bytes = line.as_bytes();
        let at = |index: usize| bytes.get(index).copied().unwrap_or_default();
        let run = |from: usize, part: fn(u8) -> bool| {
            let rest = bytes.get(from..).unwrap_or_default();
            from + rest.iter().take_while(|byte| part(**byte)).count()
        };
        let mut index = 0;
        while index < bytes.len() {
            let start = index;
            let piece = match self {
                Self::Code => {
                    let (piece, end) = match (at(index), at(index + 1)) {
                        (b'-', b'-') => (Piece::Comment, bytes.len()),
                        (b'/', b'*') => {
                            self = Self::Comment(1);
                            (Piece::Comment, index + 2)
                        }
                        (b'\'', _) => {
                            self = Self::Quoted(b'\'');
                            (Piece::Text, index + 1)
                        }
                        (b'n' | b'N', b'\'') => {
                            self = Self::Quoted(b'\'');
                            (Piece::Text, index + 2)
                        }
                        (b'"', _) => {
                            self = Self::Quoted(b'"');
                            (Piece::Name, index + 1)
                        }
                        (b'[', _) => {
                            self = Self::Bracketed;
                            (Piece::Name, index + 1)
                        }
                        (b'0'..=b'9', _) => (
                            Piece::Number,
                            run(index, |byte| is_part_of_word(byte) || byte == b'.'),
                        ),
                        (first, _) if is_part_of_word(first) => {
                            (Piece::Word, run(index, is_part_of_word))
                        }
                        (first, _) if first.is_ascii_whitespace() => {
                            index += 1;
                            continue;
                        }
                        _ => (Piece::Sign, index + 1),
                    };
                    index = end;
                    piece
                }
                Self::Quoted(b'"') | Self::Bracketed => Piece::Name,
                Self::Quoted(_) => Piece::Text,
                Self::Comment(_) => Piece::Comment,
            };
            if self != Self::Code {
                index = self.leave(bytes, index);
            }
            found(piece, start..index);
        }
        self
    }

    /// Looks for the end of what this is inside of, and returns where to go on.
    fn leave(&mut self, bytes: &[u8], mut index: usize) -> usize {
        while let Some(&byte) = bytes.get(index) {
            let next = bytes.get(index + 1);
            index += 1;
            match (*self, byte, next) {
                (Self::Quoted(quote), _, _) if byte == quote => {
                    *self = Self::Code;
                    return index;
                }
                (Self::Bracketed, b']', Some(b']')) => index += 1,
                (Self::Bracketed, b']', _) => {
                    *self = Self::Code;
                    return index;
                }
                (Self::Comment(depth), b'/', Some(b'*')) => {
                    *self = Self::Comment(depth.saturating_add(1));
                    index += 1;
                }
                (Self::Comment(depth), b'*', Some(b'/')) => {
                    index += 1;
                    if depth <= 1 {
                        *self = Self::Code;
                        return index;
                    }
                    *self = Self::Comment(depth - 1);
                }
                _ => {}
            }
        }
        index
    }
}

/// The script for [`crate::sql`]. It is cut at every `GO`.
pub(super) fn tokens(script: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut state = State::Code;
    let mut start = 0;
    for line in script.split_inclusive('\n') {
        // A comment ends before the line does.
        let text = line.trim_end_matches(['\r', '\n']);
        if state == State::Code && batches::separator(line).is_some() {
            sql::push(&mut tokens, script, Part::Cut, start..start + text.len());
        } else {
            // Inside of a text the end of the line belongs to it.
            let whole = state.after(text);
            let text = if whole == State::Code { text } else { line };
            let mut goes_on = state != State::Code;
            state = state.scan(text, |piece, range| {
                if std::mem::take(&mut goes_on) {
                    sql::extend(&mut tokens, script, start + range.end);
                    return;
                }
                let part = match piece {
                    Piece::Text => Part::Text,
                    Piece::Name => Part::Name,
                    Piece::Comment => Part::Comment,
                    Piece::Word if text[range.clone()].starts_with('@') => Part::Value,
                    Piece::Word => Part::Word,
                    Piece::Number => Part::Value,
                    Piece::Sign => Part::Sign,
                };
                let range = start + range.start..start + range.end;
                sql::push(&mut tokens, script, part, range);
            });
        }
        start += line.len();
    }
    tokens
}

/// Every letter outside of ASCII counts, which needs no decoding.
fn is_part_of_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'@' | b'#' | b'$') || !byte.is_ascii()
}
