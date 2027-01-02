//! Tells text, names and comments of a script apart from its code.

use std::ops::Range;

use crate::sql::{self, Part, Token};

/// What the scanner is inside of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Code,
    /// Up to the next of these characters: `'`, `"`, `` ` `` or `]`.
    Quoted(u8),
    /// A comment, which cannot contain others.
    Comment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Piece {
    /// Also bytes, with the `x` in front. A doubled quote ends one and begins the next.
    Text,
    /// A name in quotes or brackets.
    Name,
    Comment,
    /// A keyword or a name.
    Word,
    /// A parameter, such as `:id` or `?1`.
    Parameter,
    Number,
    /// One character that is none of the above, and no space.
    Sign,
}

impl State {
    /// Reports the pieces of a text, which can have several lines, and returns the state
    /// after it.
    pub fn scan(mut self, text: &str, mut found: impl FnMut(Piece, Range<usize>)) -> Self {
        // Everything that matters is ASCII, which never occurs inside of another
        // character.
        let bytes = text.as_bytes();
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
                        (b'-', b'-') => (Piece::Comment, run(index, |byte| byte != b'\n')),
                        (b'/', b'*') => {
                            self = Self::Comment;
                            (Piece::Comment, index + 2)
                        }
                        (b'\'', _) => {
                            self = Self::Quoted(b'\'');
                            (Piece::Text, index + 1)
                        }
                        (b'x' | b'X', b'\'') => {
                            self = Self::Quoted(b'\'');
                            (Piece::Text, index + 2)
                        }
                        (quote @ (b'"' | b'`'), _) => {
                            self = Self::Quoted(quote);
                            (Piece::Name, index + 1)
                        }
                        (b'[', _) => {
                            self = Self::Quoted(b']');
                            (Piece::Name, index + 1)
                        }
                        (b'?', _) => (Piece::Parameter, run(index + 1, |b| b.is_ascii_digit())),
                        (b':' | b'@' | b'$', next) if is_part_of_word(next) => {
                            (Piece::Parameter, run(index + 1, is_part_of_word))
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
                Self::Quoted(b'\'') => Piece::Text,
                Self::Quoted(_) => Piece::Name,
                Self::Comment => Piece::Comment,
            };
            let end = match &self {
                Self::Code => None,
                Self::Quoted(end) => Some(std::slice::from_ref(end)),
                Self::Comment => Some(&b"*/"[..]),
            };
            if let Some(end) = end {
                let rest = bytes.get(index..).unwrap_or_default();
                match rest.windows(end.len()).position(|part| part == end) {
                    Some(position) => {
                        index += position + end.len();
                        self = Self::Code;
                    }
                    None => index = bytes.len(),
                }
            }
            found(piece, start..index);
        }
        self
    }
}

/// The script for [`crate::sql`].
pub(super) fn tokens(script: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    State::Code.scan(script, |piece, range| {
        let part = match piece {
            Piece::Text => Part::Text,
            Piece::Name => Part::Name,
            Piece::Comment => Part::Comment,
            Piece::Word => Part::Word,
            Piece::Number | Piece::Parameter => Part::Value,
            Piece::Sign => Part::Sign,
        };
        sql::push(&mut tokens, script, part, range);
    });
    tokens
}

/// Every letter outside of ASCII counts, which needs no decoding. SQLite does the same.
fn is_part_of_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || !byte.is_ascii()
}
