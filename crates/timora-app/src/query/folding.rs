//! Folding the arrays and objects of JSON in an editor.
//!
//! The editor draws the arrows and hides the lines. It asks the highlighter for what
//! can be folded, see `highlight.rs`. The text itself never changes, so copying,
//! saving and running take the folded lines along.

use std::{cmp::Reverse, ops::Range, rc::Rc};

use gpui_kit::{
    Context, Entity, IntoElement as _, ParentElement as _, Styled as _, Subscription,
    component::{
        Rope, RopeExt as _,
        input::{EditorState, FoldRange},
    },
    div,
};

/// The arrays and objects with at least one line between their brackets, for text that
/// may be unfinished: a bracket that does not fit the last open one is ignored.
///
/// Whether two brackets belong together depends only on what is between them. So an
/// edit changes only the ranges that touch its lines, and the editor relies on that.
pub fn json_ranges(text: &Rope) -> Vec<FoldRange> {
    let mut ranges = Vec::new();
    let mut open: Vec<(u8, usize)> = Vec::new();
    let (mut row, mut in_text, mut escaped) = (0, false, false);
    for chunk in text.chunks() {
        for &byte in chunk.as_bytes() {
            if byte == b'\n' {
                // A text cannot go on in the next line.
                (in_text, escaped) = (false, false);
                row += 1;
            } else if in_text {
                in_text = escaped || byte != b'"';
                escaped = !escaped && byte == b'\\';
            } else {
                match byte {
                    b'"' => in_text = true,
                    b'{' => open.push((b'}', row)),
                    b'[' => open.push((b']', row)),
                    b'}' | b']' if open.last().is_some_and(|(end, _)| *end == byte) => {
                        if let Some((_, start)) = open.pop()
                            && row > start + 1
                        {
                            ranges.push(FoldRange::new(start, row));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    // A line has one arrow, and that is for the outermost one.
    ranges.sort_unstable_by_key(|range| (range.start_line, Reverse(range.end_line)));
    ranges.dedup_by_key(|range| range.start_line);
    ranges
}

/// Three dots after a folded line, which open it as well.
pub fn show_dots(editor: &mut EditorState, cx: &mut Context<EditorState>) {
    let dots = |_| div().px_1().opacity(0.6).child("…").into_any_element();
    editor.set_fold_placeholder_renderer(Some(Rc::new(dots)), cx);
}

/// Opens what is folded in these lines.
pub fn open_lines(editor: &mut EditorState, rows: Range<usize>, cx: &mut Context<EditorState>) {
    let hides = |fold: &FoldRange| fold.start_line + 1 < rows.end && rows.start < fold.end_line;
    open_where(editor, hides, cx);
}

fn open_where(
    editor: &mut EditorState,
    hides: impl Fn(&FoldRange) -> bool,
    cx: &mut Context<EditorState>,
) -> bool {
    let folded = editor.display_map().folded_ranges().iter();
    let rows: Vec<_> = folded
        .filter(|fold| hides(fold))
        .map(|fold| fold.start_line)
        .collect();
    for row in &rows {
        editor.set_folded(*row, false, cx);
    }
    !rows.is_empty()
}

/// Opens what hides a match of the search, which the editor does not do.
pub fn open_matches<T: 'static>(editor: &Entity<EditorState>, cx: &mut Context<T>) -> Subscription {
    let mut seen: Option<(Rc<Vec<Range<usize>>>, usize)> = None;
    cx.observe(editor, move |_, editor, cx| {
        let session = editor.read(cx).search_session();
        if !session.is_active() {
            seen = None;
            return;
        }
        let matches = session.matcher.matched_ranges();
        let current = session.matcher.current_match_index();
        let before = seen.replace((Rc::clone(&matches), current));
        let known = before
            .as_ref()
            .is_some_and(|(seen, _)| Rc::ptr_eq(seen, &matches));
        if known && before.is_some_and(|(_, seen)| seen == current) {
            return;
        }
        editor.update(cx, |editor, cx| {
            let text = editor.text().clone();
            let opened = open_where(
                editor,
                |fold| {
                    let start = text.line_start_offset(fold.start_line + 1);
                    let end = text.line_start_offset(fold.end_line);
                    let first = matches.partition_point(|found| found.end <= start);
                    matches.get(first).is_some_and(|found| found.start < end)
                },
                cx,
            );
            // It went to the match while that was hidden, so it has to go there again.
            if opened && known {
                editor.previous_search_match(cx);
                editor.next_search_match(cx);
            }
        });
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(text: &str) -> Vec<(usize, usize)> {
        let ranges = json_ranges(&Rope::from(text));
        ranges
            .iter()
            .map(|range| (range.start_line, range.end_line))
            .collect()
    }

    #[test]
    fn nested_arrays_and_objects_fold() {
        let text = "{\n  \"a\": [\n    1,\n    {\n      \"b\": 2\n    }\n  ],\n  \"c\": 3\n}";
        assert_eq!(ranges(text), [(0, 8), (1, 6), (3, 5)]);
        assert_eq!(
            ranges(&text.replace('\n', "\r\n")),
            [(0, 8), (1, 6), (3, 5)]
        );
        // One arrow for a line, and one line can end a part and start the next.
        assert_eq!(ranges("[{\n1\n}, {\n2\n}]"), [(0, 4), (2, 4)]);
    }

    #[test]
    fn nothing_to_hide_does_not_fold() {
        for text in ["", "[]", "[{\"a\": [1, 2]}]", "[\n]", "{\n}", "1\n2\n3"] {
            assert!(ranges(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn brackets_in_a_text_do_not_count() {
        assert_eq!(ranges("[\n\"]\",\n\"\\\"]\",\n\"\\\\\"\n]"), [(0, 4)]);
        assert!(ranges("\"[\n1\n2\n]\"").is_empty());
    }

    #[test]
    fn unfinished_json_folds_where_it_can() {
        // The first one is open, the others are still complete.
        assert_eq!(ranges("{\n[\n1\n],\n{\n2\n}"), [(1, 3), (4, 6)]);
        assert_eq!(ranges("[\n}\n1\n]"), [(0, 3)]);
        assert_eq!(ranges("[\n\"open\n]"), [(0, 2)]);
        assert_eq!(ranges("]\n}\n[\n1\n]"), [(2, 4)]);
    }
}
