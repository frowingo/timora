//! Tells text, names and comments of a script apart from its code.

use std::ops::Range;

use crate::sql::{self, Part, Token};

/// What the scanner is inside of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Code,
    /// Text in single quotes. In `E'…'` a backslash hides the character after it.
    Text {
        escapes: bool,
    },
    /// A name in double quotes.
    Name,
    /// A comment, which can contain others.
    Comment(u32),
    /// Text between two `$tag$`, which is known by the hash of its tag.
    Dollar(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Piece {
    /// A doubled quote ends one and begins the next.
    Text,
    /// A name in double quotes.
    Name,
    Comment,
    /// A keyword or a name.
    Word,
    Number,
    /// Such as `$1`.
    Parameter,
    /// One character that is none of the above, and no space.
    Sign,
}

/// The bits of [`State::Dollar`], so that a state fits into a number with others.
pub(super) const HASH_BITS: u32 = 60;

impl State {
    pub fn after(self, text: &str) -> Self {
        self.scan(text, |_, _| {})
    }

    /// Reports the pieces of a text, which can have several lines, and returns the
    /// state after it.
    pub fn scan(mut self, text: &str, mut found: impl FnMut(Piece, Range<usize>)) -> Self {
        // Everything that matters is ASCII, which never occurs inside of
        // another character.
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
                            self = Self::Comment(1);
                            (Piece::Comment, index + 2)
                        }
                        (b'\'', _) => {
                            self = Self::Text { escapes: false };
                            (Piece::Text, index + 1)
                        }
                        (
                            first @ (b'e' | b'E' | b'b' | b'B' | b'x' | b'X' | b'n' | b'N'),
                            b'\'',
                        ) => {
                            self = Self::Text {
                                escapes: first.eq_ignore_ascii_case(&b'e'),
                            };
                            (Piece::Text, index + 2)
                        }
                        (b'"', _) => {
                            self = Self::Name;
                            (Piece::Name, index + 1)
                        }
                        (b'$', b'0'..=b'9') => (
                            Piece::Parameter,
                            run(index + 1, |byte| byte.is_ascii_digit()),
                        ),
                        (b'$', _) => match tag(bytes, index) {
                            Some(end) => {
                                let tag = bytes.get(index..end).unwrap_or_default();
                                self = Self::Dollar(hash(tag));
                                (Piece::Text, end)
                            }
                            None => (Piece::Sign, index + 1),
                        },
                        (b'0'..=b'9', _) | (b'.', b'0'..=b'9') if !is_range(bytes, index) => {
                            (Piece::Number, number(bytes, index))
                        }
                        (first, _) if starts_word(first) => {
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
                Self::Name => Piece::Name,
                Self::Text { .. } | Self::Dollar(_) => Piece::Text,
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
            match (*self, byte, next) {
                (Self::Text { escapes: true }, b'\\', Some(_)) => index += 1,
                (Self::Text { .. }, b'\'', _) | (Self::Name, b'"', _) => {
                    *self = Self::Code;
                    return index + 1;
                }
                (Self::Comment(depth), b'/', Some(b'*')) => {
                    *self = Self::Comment(depth.saturating_add(1));
                    index += 1;
                }
                (Self::Comment(depth), b'*', Some(b'/')) => {
                    index += 1;
                    if depth <= 1 {
                        *self = Self::Code;
                        return index + 1;
                    }
                    *self = Self::Comment(depth - 1);
                }
                (Self::Dollar(opened), b'$', _) => {
                    if let Some(end) = tag(bytes, index)
                        && hash(bytes.get(index..end).unwrap_or_default()) == opened
                    {
                        *self = Self::Code;
                        return end;
                    }
                }
                _ => {}
            }
            index += 1;
        }
        // An escaped character can be the last one of a line.
        index.min(bytes.len())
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

/// The end of a `$tag$` that starts here.
fn tag(bytes: &[u8], start: usize) -> Option<usize> {
    let rest = bytes.get(start + 1..)?;
    let length = rest
        .iter()
        .take_while(|byte| is_part_of_word(**byte) && **byte != b'$')
        .count();
    let starts_well = rest.first().is_some_and(|first| !first.is_ascii_digit());
    (starts_well && rest.get(length) == Some(&b'$')).then_some(start + length + 2)
}

/// FNV-1a. Two tags of one script with the same hash are not worth a thought.
fn hash(tag: &[u8]) -> u64 {
    let hash = tag.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    });
    hash >> (u64::BITS - HASH_BITS)
}

/// The end of a number, also of `1.5e-3`, `0xFF` and `1_000`.
fn number(bytes: &[u8], start: usize) -> usize {
    let mut index = start;
    while let Some(&byte) = bytes.get(index) {
        let before = index.checked_sub(1).and_then(|before| bytes.get(before));
        let is_exponent = matches!(byte, b'+' | b'-')
            && index > start
            && matches!(before, Some(b'e' | b'E'))
            && bytes.get(index + 1).is_some_and(u8::is_ascii_digit)
            && !matches!(bytes.get(start + 1), Some(b'x' | b'X'));
        // `1..10` is a range in PL/pgSQL.
        let is_range = byte == b'.' && bytes.get(index + 1) == Some(&b'.');
        if is_range || !(is_part_of_word(byte) || byte == b'.' || is_exponent) {
            break;
        }
        index += 1;
    }
    index.max(start + 1)
}

/// Whether this is the second dot of `1..5`.
fn is_range(bytes: &[u8], index: usize) -> bool {
    let before = index.checked_sub(1).and_then(|before| bytes.get(before));
    bytes.get(index) == Some(&b'.') && before == Some(&b'.')
}

/// Every letter outside of ASCII counts, which needs no decoding.
fn starts_word(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || !byte.is_ascii()
}

fn is_part_of_word(byte: u8) -> bool {
    starts_word(byte) || byte.is_ascii_digit() || byte == b'$'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces(text: &str) -> Vec<(Piece, &str)> {
        let mut pieces = Vec::new();
        State::Code.scan(text, |piece, range| pieces.push((piece, &text[range])));
        pieces
    }

    #[test]
    fn quotes_of_every_kind_end_where_the_server_ends_them() {
        use Piece::{Name, Sign, Text, Word};
        for (text, expected) in [
            (r"'a\' b", vec![(Text, r"'a\'"), (Word, "b")]),
            (r"E'a\' b'", vec![(Text, r"E'a\' b'")]),
            ("'it''s'", vec![(Text, "'it'"), (Text, "'s'")]),
            (r#""a;b" c"#, vec![(Name, r#""a;b""#), (Word, "c")]),
            ("$$a;$b$;$$;", vec![(Text, "$$a;$b$;$$"), (Sign, ";")]),
            (
                "$f$ $$ $g$ $f$ x",
                vec![(Text, "$f$ $$ $g$ $f$"), (Word, "x")],
            ),
            ("a$b$ c", vec![(Word, "a$b$"), (Word, "c")]),
        ] {
            assert_eq!(pieces(text), expected, "{text}");
        }
    }

    #[test]
    fn numbers_and_parameters_are_whole() {
        for text in ["1", "1.5e-3", ".5", "0xFF", "1_000", "2E+10"] {
            assert_eq!(pieces(text), [(Piece::Number, text)]);
        }
        assert_eq!(
            pieces("$1-1"),
            [
                (Piece::Parameter, "$1"),
                (Piece::Sign, "-"),
                (Piece::Number, "1")
            ]
        );
        assert_eq!(pieces("1..5").len(), 4);
    }
}
