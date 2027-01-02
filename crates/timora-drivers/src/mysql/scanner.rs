//! Tells text, names and comments of a script apart from its code.

use std::ops::Range;

use crate::sql::{self, Part, Token};

use super::script;

/// What the scanner is inside of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum State {
    #[default]
    Code,
    /// Up to the next of these characters: `'`, `"` or `` ` ``.
    Quoted(u8),
    /// A comment, which cannot contain others.
    Comment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Piece {
    /// Also bytes, with the `x` in front. A doubled quote ends one and begins the next.
    Text,
    /// A name in quotes.
    Name,
    Comment,
    /// A keyword or a name.
    Word,
    /// Such as `@total` or `@@sql_mode`.
    Variable,
    Number,
    /// One character that is none of the above, and no space.
    Sign,
}

impl State {
    /// Reports the pieces of a text, which can have several lines, and returns the state
    /// after it.
    pub fn scan(mut self, text: &str, mut found: impl FnMut(Piece, Range<usize>)) -> Self {
        let mut index = 0;
        while let Some((piece, range)) = self.next(text, index) {
            index = range.end;
            found(piece, range);
        }
        self
    }

    /// The piece at this place or behind the spaces there. `None` at the end.
    pub fn next(&mut self, text: &str, index: usize) -> Option<(Piece, Range<usize>)> {
        // Everything that matters is ASCII, which never occurs inside of another
        // character.
        let bytes = text.as_bytes();
        let at = |index: usize| bytes.get(index).copied().unwrap_or_default();
        let run = |from: usize, part: fn(u8) -> bool| {
            let rest = bytes.get(from..).unwrap_or_default();
            from + rest.iter().take_while(|byte| part(**byte)).count()
        };
        let start = match self {
            Self::Code => run(index, |byte| byte.is_ascii_whitespace()),
            _ => index,
        };
        if start >= bytes.len() {
            return None;
        }
        let quoted = |quote: u8| {
            if quote == b'`' {
                Piece::Name
            } else {
                Piece::Text
            }
        };
        let (piece, inside) = match *self {
            Self::Quoted(quote) => (quoted(quote), start),
            Self::Comment => (Piece::Comment, start),
            Self::Code => match (at(start), at(start + 1)) {
                (b'#', _) => return Some((Piece::Comment, start..run(start, is_not_line_end))),
                // Without a space `1--1` is a calculation.
                (b'-', b'-') if at(start + 2) <= b' ' => {
                    return Some((Piece::Comment, start..run(start, is_not_line_end)));
                }
                (b'/', b'*') => {
                    *self = Self::Comment;
                    (Piece::Comment, start + 2)
                }
                (quote @ (b'\'' | b'"' | b'`'), _) => {
                    *self = Self::Quoted(quote);
                    (quoted(quote), start + 1)
                }
                (b'x' | b'X' | b'b' | b'B' | b'n' | b'N', b'\'') => {
                    *self = Self::Quoted(b'\'');
                    (Piece::Text, start + 2)
                }
                (b'@', _) => {
                    let end = run(start + 1, |byte| byte == b'@');
                    return Some((
                        Piece::Variable,
                        start..run(end, |byte| is_part_of_word(byte) || byte == b'.'),
                    ));
                }
                (b'0'..=b'9', _) => {
                    let end = run(start, |byte| is_part_of_word(byte) || byte == b'.');
                    return Some((Piece::Number, start..end));
                }
                (first, _) if is_part_of_word(first) => {
                    return Some((Piece::Word, start..run(start, is_part_of_word)));
                }
                _ => return Some((Piece::Sign, start..start + 1)),
            },
        };
        let rest = bytes.get(inside..).unwrap_or_default();
        let length = match *self {
            Self::Quoted(quote) => end_of_quoted(rest, quote),
            _ => rest
                .windows(2)
                .position(|part| part == b"*/")
                .map(|at| at + 2),
        };
        if length.is_some() {
            *self = Self::Code;
        }
        Some((
            piece,
            start..length.map_or(bytes.len(), |length| inside + length),
        ))
    }
}

/// Behind the closing quote. A backslash takes the meaning from the character after it, but
/// not in a name.
fn end_of_quoted(rest: &[u8], quote: u8) -> Option<usize> {
    let mut index = 0;
    while let Some(byte) = rest.get(index) {
        match *byte {
            b'\\' if quote != b'`' => index += 2,
            byte if byte == quote => return Some(index + 1),
            _ => index += 1,
        }
    }
    None
}

/// The script for [`crate::sql`]. It is cut where the driver cuts it, because the
/// delimiter can be another one than the semicolon.
pub(super) fn tokens(script: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    for statement in script::split(script) {
        // The text is a part of the script.
        let start = statement.text.as_ptr().addr() - script.as_ptr().addr();
        State::Code.scan(statement.text, |piece, range| {
            let part = match piece {
                Piece::Text => Part::Text,
                Piece::Name => Part::Name,
                Piece::Comment => Part::Comment,
                Piece::Word => Part::Word,
                Piece::Number | Piece::Variable => Part::Value,
                Piece::Sign => Part::Sign,
            };
            let range = start + range.start..start + range.end;
            sql::push(&mut tokens, script, part, range);
        });
        let end = start + statement.text.len();
        let rest = script.get(end..).unwrap_or_default();
        if !rest.trim().is_empty() {
            sql::push(&mut tokens, script, Part::Cut, end..end);
        }
    }
    tokens
}

fn is_not_line_end(byte: u8) -> bool {
    byte != b'\n'
}

/// Every letter outside of ASCII counts, which needs no decoding.
fn is_part_of_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || !byte.is_ascii()
}
