//! A cursor on every line from the one where the cursor is to the one that is
//! clicked with Shift and Option (Alt), as in Azure Data Studio.
//!
//! The editor makes such a block only while the mouse is dragged from its first line.
//! A click with these keys just moves the cursor, so the rest is done here.

use std::ops::Range;

use super::folding;
use gpui_kit::{
    Context, Entity, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point,
    component::input::{EditorState, Rope, RopeExt as _},
    px,
};

/// Moving the mouse less than this is a click and not a drag.
const CLICK_DISTANCE: Pixels = px(4.);

#[derive(Default)]
pub struct Columns {
    /// Where the button went down, and the cursor before that.
    press: Option<(Point<Pixels>, usize)>,
    /// The start and the end of the last block. The next click changes its end.
    last: Option<(usize, usize)>,
}

impl Columns {
    /// Before the editor gets it.
    pub fn press(&mut self, event: &MouseDownEvent, editor: &EditorState) {
        let (keys, cursor) = (event.modifiers, editor.cursor());
        let is_block = event.button == MouseButton::Left
            && event.click_count == 1
            && keys.alt
            && keys.shift
            && !keys.control
            && !keys.platform;
        let start = match self.last {
            Some((start, end)) if end == cursor && editor.selections().len() > 1 => start,
            _ => cursor,
        };
        self.press = is_block.then_some((event.position, start));
    }

    /// The editor has moved the cursor to the place of the click by now.
    pub fn release<T>(
        &mut self,
        event: &MouseUpEvent,
        editor: &Entity<EditorState>,
        cx: &mut Context<T>,
    ) {
        let Some((position, start)) = self.press.take() else {
            return;
        };
        if (event.position - position).magnitude() > f64::from(CLICK_DISTANCE) {
            return;
        }
        editor.update(cx, |editor, cx| {
            let end = editor.cursor();
            let block = block(editor.text(), start, end);
            // Nobody should type into lines that are hidden.
            let row = |offset| editor.text().offset_to_point(offset).row;
            let rows = row(start.min(end))..row(start.max(end)) + 1;
            folding::open_lines(editor, rows, cx);
            editor.set_selections(block, cx);
            self.last = Some((start, editor.cursor()));
            cx.notify();
        });
    }
}

/// The part of each line between the two columns, the line of `to` first. Shorter
/// lines have less of it, or only a cursor at their end.
///
/// From the end of a line to the end of another it is the end of every line, however
/// long they are.
fn block(text: &Rope, from: usize, to: usize) -> Vec<(Range<usize>, bool)> {
    let (first, last) = (from.min(to), from.max(to));
    let rows = text.offset_to_point(first).row..=text.offset_to_point(last).row;
    let end = |row: usize| {
        let line = text.slice_line(row);
        let is_windows = line.len() > 0 && line.byte(line.len() - 1) == b'\r';
        text.line_start_offset(row) + line.len() - usize::from(is_windows)
    };
    let row_of = |offset| text.offset_to_point(offset).row;
    let column = |offset: usize| {
        let start = text.line_start_offset(row_of(offset));
        text.slice(start..offset).chars().count()
    };
    let ends = [from, to].map(|offset| offset == end(row_of(offset)));
    let (from_column, to_column) = (column(from), column(to));
    let place = |row: usize, column: usize| {
        let start = text.line_start_offset(row);
        let line = text.slice(start..end(row));
        start + line.chars().take(column).map(char::len_utf8).sum::<usize>()
    };
    let mut block: Vec<_> = rows
        .map(|row| {
            if ends == [true, true] {
                return (end(row)..end(row), false);
            }
            let (from, to) = (place(row, from_column), place(row, to_column));
            (from.min(to)..from.max(to), to < from)
        })
        .collect();
    // The first one is the one that the editor keeps in view.
    if to > from {
        block.reverse();
    }
    block
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(text: &str, from: usize, to: usize) -> Vec<(Range<usize>, bool)> {
        block(&Rope::from(text), from, to)
    }

    #[test]
    fn a_block_has_a_part_of_every_line() {
        // Lines that are too short, with letters of several bytes.
        let text = "abcd\nşğ\n\nabcdef";
        assert_eq!(
            places(text, 1, 14),
            [
                (12..14, false),
                (10..10, false),
                (7..9, false),
                (1..3, false)
            ]
        );
        assert_eq!(
            places(text, 14, 1),
            [(1..3, true), (7..9, true), (10..10, false), (12..14, true)]
        );
        // The same column is a cursor.
        assert_eq!(places("ab\nab", 1, 4), [(4..4, false), (1..1, false)]);
        assert_eq!(places("ab", 1, 1), [(1..1, false)]);
    }

    #[test]
    fn from_end_to_end_is_the_end_of_every_line() {
        let text = "ab\r\nabcdef\r\n\r\nabc";
        assert_eq!(
            places(text, 2, 17),
            [
                (17..17, false),
                (12..12, false),
                (10..10, false),
                (2..2, false)
            ]
        );
    }
}
