//! Splits shell syntax into pieces, for the parser and the colours.

/// What a piece of text is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Piece {
    Space,
    Comment,
    /// Text in `'`, `"` or `` ` ``, with its quotes.
    Text,
    /// `/pattern/flags`.
    Regex,
    Number,
    /// A name or a keyword.
    Word,
    /// One character.
    Sign,
}

/// What a line can start inside of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum State {
    #[default]
    Code,
    Comment,
    Template,
}

/// Goes through text and reports each piece with where it ends and whether
/// that is really its end, or only the end of the text or line.
pub(super) struct Scanner<'a> {
    text: &'a str,
    position: usize,
    state: State,
    /// Whether a slash starts a regular expression, because a value can stand
    /// here.
    value_possible: bool,
}

pub(super) struct Scanned {
    pub piece: Piece,
    pub start: usize,
    pub end: usize,
    pub complete: bool,
}

impl<'a> Scanner<'a> {
    pub(super) fn new(text: &'a str, state: State) -> Self {
        Self {
            text,
            position: 0,
            state,
            value_possible: true,
        }
    }

    /// What the text after this one starts inside of.
    pub(super) fn state(&self) -> State {
        self.state
    }

    fn finish(&mut self, piece: Piece, length: Option<usize>, state: State) -> Scanned {
        let start = self.position;
        self.position = length.map_or(self.text.len(), |length| start + length);
        self.state = if length.is_some() { State::Code } else { state };
        match piece {
            Piece::Space | Piece::Comment => {}
            Piece::Sign => {
                let sign = self.text.as_bytes()[start];
                self.value_possible = !matches!(sign, b')' | b']' | b'}');
            }
            _ => self.value_possible = false,
        }
        Scanned {
            piece,
            start,
            end: self.position,
            complete: length.is_some(),
        }
    }
}

impl Iterator for Scanner<'_> {
    type Item = Scanned;

    fn next(&mut self) -> Option<Scanned> {
        let rest = &self.text[self.position..];
        let first = rest.chars().next()?;
        let while_true = |test: fn(char) -> bool| rest.find(|c| !test(c)).unwrap_or(rest.len());
        Some(match (self.state, first) {
            (State::Comment, _) => self.finish(Piece::Comment, comment_end(rest), State::Comment),
            (State::Template, _) => self.finish(Piece::Text, text_end(rest, '`'), State::Template),
            (_, ' ' | '\t' | '\r' | '\n') => {
                let length = while_true(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
                self.finish(Piece::Space, Some(length), State::Code)
            }
            (_, '/') if rest.starts_with("//") => {
                let length = rest.find('\n').unwrap_or(rest.len());
                self.finish(Piece::Comment, Some(length), State::Code)
            }
            (_, '/') if rest.starts_with("/*") => {
                let end = comment_end(&rest[2..]).map(|end| end + 2);
                self.finish(Piece::Comment, end, State::Comment)
            }
            (_, '`') => {
                let end = text_end(&rest[1..], '`').map(|end| end + 1);
                self.finish(Piece::Text, end, State::Template)
            }
            (_, '"' | '\'') => {
                // These end with their line, so that a forgotten quote does not
                // take the rest of the text with it.
                let line = rest.find('\n').unwrap_or(rest.len());
                let end = text_end(&rest[1..line], first).map(|end| end + 1);
                let mut scanned = self.finish(Piece::Text, Some(end.unwrap_or(line)), State::Code);
                scanned.complete = end.is_some();
                scanned
            }
            (_, '/') if self.value_possible && regex_end(rest).is_some() => {
                self.finish(Piece::Regex, regex_end(rest), State::Code)
            }
            (_, '0'..='9') => {
                let bytes = rest.as_bytes();
                let part = |index: usize| {
                    let sign = matches!(bytes[index], b'+' | b'-')
                        && matches!(bytes[index - 1], b'e' | b'E')
                        && !rest.starts_with("0x");
                    bytes[index].is_ascii_alphanumeric()
                        || matches!(bytes[index], b'.' | b'_')
                        || sign
                };
                let end = (1..bytes.len()).find(|index| !part(*index));
                self.finish(Piece::Number, Some(end.unwrap_or(bytes.len())), State::Code)
            }
            (_, first) if in_word(first) => {
                let length = while_true(in_word);
                self.finish(Piece::Word, Some(length), State::Code)
            }
            (_, first) => self.finish(Piece::Sign, Some(first.len_utf8()), State::Code),
        })
    }
}

pub(super) fn in_word(character: char) -> bool {
    character.is_alphanumeric() || matches!(character, '_' | '$')
}

fn comment_end(text: &str) -> Option<usize> {
    text.find("*/").map(|end| end + 2)
}

/// Where text with this quote ends, after the quote.
fn text_end(text: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (index, character) in text.char_indices() {
        match character {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            _ if character == quote => return Some(index + 1),
            _ => {}
        }
    }
    None
}

/// Where a regular expression that starts here ends. A slash inside of `[]`
/// belongs to it.
fn regex_end(text: &str) -> Option<usize> {
    let (mut escaped, mut in_class) = (false, false);
    for (index, character) in text.char_indices().skip(1) {
        match character {
            '\n' => return None,
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' => in_class = true,
            ']' => in_class = false,
            '/' if !in_class => {
                let flags = &text[index + 1..];
                let length = flags.find(|c| !in_word(c)).unwrap_or(flags.len());
                return Some(index + 1 + length);
            }
            _ => {}
        }
    }
    None
}
