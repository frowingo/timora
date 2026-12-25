//! Checks, formats and colours JSON.
//!
//! Formatting only changes the space between the parts. It does not go through
//! values, which would lose duplicate names and the digits of long numbers.

use std::{fmt, ops::Range};

use timora_core::{Highlighter, LineState, TokenKind};

const INDENT: &str = "  ";
/// Deeper than any real document. Every level makes all lines in it longer.
const MAX_DEPTH: usize = 500;

/// Where a text stops being JSON.
#[derive(Debug, PartialEq, Eq)]
pub struct Invalid {
    pub line: usize,
    /// In characters, from 1.
    pub column: usize,
    message: &'static str,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            line,
            column,
            message,
        } = self;
        write!(f, "Line {line}, column {column}: {message}")
    }
}

#[derive(Clone, Copy)]
enum Part<'a> {
    /// A name, text, a number or a word, exactly as written.
    Piece(&'a str),
    Open(char),
    Close(char),
    Colon,
    Comma,
}

/// What may come next.
#[derive(Clone, Copy, PartialEq)]
enum Next {
    Value,
    ValueOrEnd,
    Name,
    NameOrEnd,
    Colon,
    CommaOrEnd,
    Nothing,
}

pub fn check(text: &str) -> Result<(), Invalid> {
    parts(text, |_| {})
}

/// One name or item per line. `indent` comes before every line but the first.
pub fn beautify(text: &str, indent: &str) -> Result<String, Invalid> {
    let line_end = match text.contains("\r\n") {
        true => "\r\n",
        false => "\n",
    };
    let mut result = String::with_capacity(text.len() * 2);
    let mut depth = 0;
    let mut opened = false;
    parts(text, |part| {
        let new_line = |result: &mut String, depth| {
            result.push_str(line_end);
            result.push_str(indent);
            (0..depth).for_each(|_| result.push_str(INDENT));
        };
        if opened && !matches!(part, Part::Close(_)) {
            new_line(&mut result, depth);
        }
        let was_opened = std::mem::replace(&mut opened, matches!(part, Part::Open(_)));
        match part {
            Part::Piece(piece) => result.push_str(piece),
            Part::Open(bracket) => {
                result.push(bracket);
                depth += 1;
            }
            Part::Close(bracket) => {
                depth -= 1;
                if !was_opened {
                    new_line(&mut result, depth);
                }
                result.push(bracket);
            }
            Part::Colon => result.push_str(": "),
            Part::Comma => {
                result.push(',');
                new_line(&mut result, depth);
            }
        }
    })?;
    Ok(result)
}

fn parts<'a>(text: &'a str, mut found: impl FnMut(Part<'a>)) -> Result<(), Invalid> {
    let bytes = text.as_bytes();
    let mut open: Vec<char> = Vec::new();
    let mut next = Next::Value;
    let mut at = 0;
    loop {
        while matches!(bytes.get(at), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            at += 1;
        }
        let Some(&byte) = bytes.get(at) else {
            return match next {
                Next::Nothing => Ok(()),
                _ => Err(invalid(text, at, "The text ends too early.")),
            };
        };
        let after_value = match open.is_empty() {
            true => Next::Nothing,
            false => Next::CommaOrEnd,
        };
        let value_may_come = matches!(next, Next::Value | Next::ValueOrEnd);
        match byte {
            b'{' | b'[' if value_may_come => {
                if open.len() == MAX_DEPTH {
                    return Err(invalid(text, at, "Too many levels inside each other."));
                }
                let (bracket, end, inside) = match byte {
                    b'{' => ('{', '}', Next::NameOrEnd),
                    _ => ('[', ']', Next::ValueOrEnd),
                };
                open.push(end);
                next = inside;
                found(Part::Open(bracket));
                at += 1;
            }
            b'}' | b']'
                if open.last() == Some(&char::from(byte))
                    && matches!(next, Next::ValueOrEnd | Next::NameOrEnd | Next::CommaOrEnd) =>
            {
                open.pop();
                next = match open.is_empty() {
                    true => Next::Nothing,
                    false => Next::CommaOrEnd,
                };
                found(Part::Close(char::from(byte)));
                at += 1;
            }
            b',' if next == Next::CommaOrEnd => {
                next = match open.last() {
                    Some('}') => Next::Name,
                    _ => Next::Value,
                };
                found(Part::Comma);
                at += 1;
            }
            b':' if next == Next::Colon => {
                next = Next::Value;
                found(Part::Colon);
                at += 1;
            }
            b'"' if value_may_come || matches!(next, Next::Name | Next::NameOrEnd) => {
                let end =
                    text_end(bytes, at).map_err(|(at, message)| invalid(text, at, message))?;
                next = match value_may_come {
                    true => after_value,
                    false => Next::Colon,
                };
                found(Part::Piece(&text[at..end]));
                at = end;
            }
            _ if value_may_come => {
                let end = word_end(bytes, at);
                let word = &text[at..end];
                if !matches!(word, "true" | "false" | "null") && !is_number(word.as_bytes()) {
                    return Err(invalid(text, at, "Expected a value."));
                }
                next = after_value;
                found(Part::Piece(word));
                at = end;
            }
            _ => {
                let message = match next {
                    Next::Name | Next::NameOrEnd => "Expected a name in double quotes.",
                    Next::Colon => "Expected a colon after the name.",
                    Next::CommaOrEnd => "Expected a comma or a closing bracket.",
                    _ => "Expected nothing after the end.",
                };
                return Err(invalid(text, at, message));
            }
        }
    }
}

fn word_end(bytes: &[u8], start: usize) -> usize {
    let part_of_word = |byte: &u8| byte.is_ascii_alphanumeric() || b"+-.".contains(byte);
    let length = bytes[start..].iter().take_while(|byte| part_of_word(byte));
    start + length.count()
}

/// The end of the text that starts with the quote at `start`.
fn text_end(bytes: &[u8], start: usize) -> Result<usize, (usize, &'static str)> {
    let mut at = start + 1;
    loop {
        match bytes.get(at) {
            None => return Err((start, "This text has no closing quote.")),
            Some(b'"') => return Ok(at + 1),
            Some(b'\\') => {
                let is_hex = |digits: &[u8]| digits.iter().all(u8::is_ascii_hexdigit);
                at += match bytes.get(at + 1) {
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => 2,
                    Some(b'u') if bytes.get(at + 2..at + 6).is_some_and(is_hex) => 6,
                    _ => return Err((at, "Unknown escape in a text.")),
                };
            }
            Some(0..0x20) => return Err((at, "A line break or control character in a text.")),
            Some(_) => at += 1,
        }
    }
}

fn is_number(word: &[u8]) -> bool {
    fn digits(word: &[u8]) -> Option<&[u8]> {
        let count = word.iter().take_while(|byte| byte.is_ascii_digit()).count();
        (count > 0).then(|| &word[count..])
    }
    let word = word.strip_prefix(b"-").unwrap_or(word);
    let rest = match word.strip_prefix(b"0") {
        Some(rest) => Some(rest),
        None => digits(word),
    };
    let rest = rest.and_then(|rest| match rest.strip_prefix(b".") {
        Some(fraction) => digits(fraction),
        None => Some(rest),
    });
    let rest = rest.and_then(|rest| match rest {
        [b'e' | b'E', b'+' | b'-', power @ ..] | [b'e' | b'E', power @ ..] => digits(power),
        _ => Some(rest),
    });
    rest.is_some_and(<[u8]>::is_empty)
}

fn invalid(text: &str, at: usize, message: &'static str) -> Invalid {
    let before = &text[..at];
    let line_start = before.rfind('\n').map_or(0, |end| end + 1);
    Invalid {
        line: before.matches('\n').count() + 1,
        column: before[line_start..].chars().count() + 1,
        message,
    }
}

/// Colours for JSON. Nothing in it goes on in the next line.
pub struct Colours;

impl Highlighter for Colours {
    fn after_line(&self, _: &str, state: LineState) -> LineState {
        state
    }

    fn tokens(&self, line: &str, _: LineState, found: &mut dyn FnMut(Range<usize>, TokenKind)) {
        let bytes = line.as_bytes();
        let mut at = 0;
        while let Some(byte) = bytes.get(at) {
            let end = match byte {
                // An unfinished text goes on to the end of the line.
                b'"' => text_end(bytes, at).unwrap_or_else(|_| closing_quote(bytes, at)),
                b'-' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => word_end(bytes, at),
                _ => {
                    at += 1;
                    continue;
                }
            };
            let is_name = line[end..].trim_start().starts_with(':');
            let kind = match &line[at..end] {
                _ if *byte == b'"' && is_name => Some(TokenKind::Variable),
                _ if *byte == b'"' => Some(TokenKind::Text),
                "true" | "false" | "null" => Some(TokenKind::Keyword),
                word => is_number(word.as_bytes()).then_some(TokenKind::Number),
            };
            if let Some(kind) = kind {
                found(at..end, kind);
            }
            at = end;
        }
    }
}

/// Like `text_end`, for a text that is not valid.
fn closing_quote(bytes: &[u8], start: usize) -> usize {
    let mut escaped = false;
    let rest = bytes.iter().enumerate().skip(start + 1);
    for (at, byte) in rest {
        match byte {
            b'"' if !escaped => return at + 1,
            b'\\' => escaped = !escaped,
            _ => escaped = false,
        }
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_keeps_the_data_as_it_is_written() {
        let text = r#" {"b":1,"a":12345678901234567890.123000,"a":-0.0E+07,"ş":"İçğ\u0131\n",
            "none":{},"empty":[ ],"list":[1,[true,null],{"x":"{,:}"}]}  "#;
        let expected = r#"{
  "b": 1,
  "a": 12345678901234567890.123000,
  "a": -0.0E+07,
  "ş": "İçğ\u0131\n",
  "none": {},
  "empty": [],
  "list": [
    1,
    [
      true,
      null
    ],
    {
      "x": "{,:}"
    }
  ]
}"#;
        assert_eq!(beautify(text, "").unwrap(), expected);
        assert_eq!(beautify(expected, "").unwrap(), expected, "a second time");
    }

    #[test]
    fn formatting_keeps_line_ends_and_the_indent_of_a_selection() {
        assert_eq!(beautify("[1,\r\n2]", "").unwrap(), "[\r\n  1,\r\n  2\r\n]");
        assert_eq!(beautify("[1]", "\t").unwrap(), "[\n\t  1\n\t]");
    }

    #[test]
    fn says_where_it_is_invalid() {
        for (text, line, column) in [
            ("", 1, 1),
            ("{\"a\": 1,\n  \"ş\": 1 2}", 2, 10),
            ("{\"a\": 1,}", 1, 9),
            ("[1,]", 1, 4),
            ("[1}", 1, 3),
            ("{'a': 1}", 1, 2),
            ("{\"a\" 1}", 1, 6),
            ("[\"a\nb\"]", 1, 4),
            ("[\"\\x\"]", 1, 3),
            ("[\"\\u12g4\"]", 1, 3),
            ("[\"open", 1, 2),
            ("[1", 1, 3),
            ("[] []", 1, 4),
            ("[nul]", 1, 2),
        ] {
            let error = check(text).unwrap_err();
            assert_eq!(
                (error.line, error.column),
                (line, column),
                "{text}: {error}"
            );
        }
        for number in ["01", "1.", ".5", "+1", "1e", "-", "1.2.3", "0x1"] {
            assert!(check(number).is_err(), "{number}");
        }
        for number in ["0", "-0", "10", "1.50", "1e5", "1E-5", "0.1e+10"] {
            assert!(check(number).is_ok(), "{number}");
        }
    }

    #[test]
    fn agrees_with_another_reader() {
        // Any pieces do, as long as they are the same every time.
        let pieces = [
            "{", "}", "[", "]", ",", ":", "\"a\"", "1", " ", "true", "-", "\"", ".",
        ];
        let mut random = 11usize;
        for _ in 0..200_000 {
            let mut text = String::new();
            for _ in 0..random % 9 {
                random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345) % (1 << 31);
                text.push_str(pieces[(random >> 8) % pieces.len()]);
            }
            random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345) % (1 << 31);
            let expected = serde_json::from_str::<serde::de::IgnoredAny>(&text).is_ok();
            assert_eq!(check(&text).is_ok(), expected, "{text}");
        }
    }

    #[test]
    fn too_many_levels_are_an_error() {
        assert!(check(&"[".repeat(1_000_000)).is_err());
        let deep = "[".repeat(MAX_DEPTH) + &"]".repeat(MAX_DEPTH);
        assert!(beautify(&deep, "").is_ok());
    }

    #[test]
    fn names_differ_from_text() {
        let line = r#"  "a\"b" : ["x", -1.5, nul, null, "op"#;
        let mut found = Vec::new();
        Colours.tokens(line, LineState::default(), &mut |range, kind| {
            found.push((&line[range], kind));
        });
        assert_eq!(
            found,
            [
                (r#""a\"b""#, TokenKind::Variable),
                (r#""x""#, TokenKind::Text),
                ("-1.5", TokenKind::Number),
                ("null", TokenKind::Keyword),
                (r#""op"#, TokenKind::Text),
            ]
        );
    }
}
