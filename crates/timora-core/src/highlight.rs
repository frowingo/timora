//! Colours for the text of a query, one line at a time.

use std::ops::Range;

/// What a part of a query is. Anything else, such as a name or a sign, has no
/// colour of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Keyword,
    Type,
    Function,
    Variable,
    Text,
    Number,
    Comment,
}

/// What a line starts inside of, such as a comment that began above it. Only
/// the language that made it knows its meaning, except that the default is the
/// start of a script.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineState(pub u64);

/// The words and signs of one query language.
///
/// It must not need the lines around a line, other than through [`LineState`].
/// So the editor can colour only the lines on the screen, and an unfinished
/// statement cannot change the colours of the next one. It runs on the UI
/// thread: a line is short, and no method may wait for anything.
pub trait Highlighter: Send + Sync {
    /// What the line after this one starts inside of.
    fn after_line(&self, line: &str, start: LineState) -> LineState;

    /// Reports the parts of a line that have a colour, in order and without
    /// overlaps, as ranges of bytes.
    fn tokens(&self, line: &str, start: LineState, found: &mut dyn FnMut(Range<usize>, TokenKind));
}
