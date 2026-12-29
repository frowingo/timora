//! Connects the colours of a query language to the editor.

use std::{cell::Cell, iter, ops::Range, rc::Rc};

use gpui_kit::{
    Context, HighlightStyle, SharedString, Window,
    component::{
        Rope, RopeExt as _,
        input::{
            EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter,
            InputHighlighterFactory,
        },
    },
};
use timora_core::{Highlighter, LineState, TokenKind};

use super::{folding, json, kind::Kind};

/// In bytes. Longer lines are not wrapped and have no colours, because both
/// work on the whole line, with every key. On a megabyte of JSON in one line
/// wrapping alone took two seconds.
const LONGEST_LINE: usize = 10_000;

/// Fast also for a long text: a line that is too long covers at least one of
/// the places that are looked at.
pub fn has_very_long_line(text: &Rope) -> bool {
    let mut places = (LONGEST_LINE..text.len()).step_by(LONGEST_LINE);
    places.any(|place| {
        let row = text.offset_to_point(place).row;
        text.slice_line(row).len() > LONGEST_LINE
    })
}

/// Once an editor has a factory it cannot go back to the kit's own grammars. A
/// tab can change its kind, so all colours come from here.
/// `query` has the colours of the query language, if the tab is a query.
pub fn factory(kind: Kind, query: Option<&'static dyn Highlighter>) -> InputHighlighterFactory {
    let language = match kind {
        Kind::Sql | Kind::MongoDb => query,
        Kind::Json => Some(&json::Colours as &dyn Highlighter),
        Kind::Text => None,
    };
    let folds = kind == Kind::Json;
    Rc::new(move |_| {
        language.map(|language| {
            let mut colours = Colours::new(language);
            colours.folds = folds;
            Box::new(colours) as _
        })
    })
}

/// Knows what each line starts inside of, and colours a line only when it is
/// drawn. After an edit it goes on only until a line starts as it did before.
struct Colours {
    language: &'static dyn Highlighter,
    text: Rope,
    /// One for each line of `text`.
    starts: Vec<LineState>,
    /// Whether it is JSON, the only kind with parts that fold.
    folds: bool,
    /// Whether the editor has all that can be folded in `text`.
    gave_folds: Cell<bool>,
}

impl Colours {
    fn new(language: &'static dyn Highlighter) -> Self {
        Self {
            language,
            text: Rope::new(),
            starts: vec![LineState::default()],
            folds: false,
            gave_folds: Cell::new(false),
        }
    }

    fn change(&mut self, edit: Option<InputEdit>, text: &Rope) {
        self.text = text.clone();
        self.gave_folds.set(false);
        let lines = text.lines_len();
        // The lines whose text is new. The ones after them only moved.
        let changed = edit.and_then(|edit| self.replace_lines(&edit, lines));
        let (first, last) = changed.unwrap_or_else(|| {
            self.starts = vec![LineState::default(); lines];
            (0, lines)
        });
        let mut state = self.starts.get(first).copied().unwrap_or_default();
        for row in first..lines {
            state = self
                .language
                .after_line(&text.slice_line(row).to_string(), state);
            let Some(next) = self.starts.get_mut(row + 1) else {
                return;
            };
            if row >= last && *next == state {
                return;
            }
            *next = state;
        }
    }

    /// Makes room for the lines of an edit. `None` if it does not fit what is
    /// known, and then everything has to be looked at again.
    fn replace_lines(&mut self, edit: &InputEdit, lines: usize) -> Option<(usize, usize)> {
        let first = edit.start_position.row;
        let (old, new) = (edit.old_end_position.row, edit.new_end_position.row);
        if old < first || new < first || old >= self.starts.len() {
            return None;
        }
        let added = iter::repeat_n(LineState::default(), new - first);
        self.starts.splice(first + 1..=old, added);
        (self.starts.len() == lines).then_some((first, new))
    }
}

impl InputHighlighter for Colours {
    /// Only the kit's own features ask for it, and none of them is in use.
    fn language(&self) -> SharedString {
        SharedString::default()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _: &mut Window,
        _: &mut Context<EditorState>,
    ) {
        self.change(edit, text);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut styles = Vec::new();
        let mut covered = range.start;
        let first = self.text.offset_to_point(range.start).row;
        for (row, state) in self.starts.iter().enumerate().skip(first) {
            let offset = self.text.line_start_offset(row);
            if offset >= range.end {
                break;
            }
            let line = self.text.slice_line(row);
            if line.len() > LONGEST_LINE {
                continue;
            }
            let line = line.to_string();
            self.language.tokens(&line, *state, &mut |token, kind| {
                let start = (offset + token.start).max(covered);
                let end = (offset + token.end).min(range.end);
                if start >= end {
                    return;
                }
                if start > covered {
                    styles.push((covered..start, HighlightStyle::default()));
                }
                let style = resolver.style(theme_name(kind)).unwrap_or_default();
                styles.push((start..end, style));
                covered = end;
            });
        }
        if covered < range.end {
            styles.push((covered..range.end, HighlightStyle::default()));
        }
        styles
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        self.gave_folds.set(true);
        match self.folds {
            true => folding::json_ranges(text),
            false => Vec::new(),
        }
    }

    /// The editor asks once for each place of an edit, with 10,000 cursors as often. The
    /// first answer has everything, so the others have nothing to add.
    fn fold_ranges_for_edit(&self, _: Range<usize>, text: &Rope) -> Vec<FoldRange> {
        match self.gave_folds.get() {
            true => Vec::new(),
            false => self.fold_ranges(text),
        }
    }
}

/// The name that themes use.
fn theme_name(kind: TokenKind) -> &'static str {
    match kind {
        TokenKind::Keyword => "keyword",
        TokenKind::Type => "type",
        TokenKind::Function => "function",
        TokenKind::Variable => "variable.special",
        TokenKind::Text => "string",
        TokenKind::Number => "number",
        TokenKind::Comment => "comment",
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use gpui_kit::component::highlighter::HighlightTheme;
    use timora_core::Driver as _;
    use timora_drivers::SqlServer;

    use super::*;

    fn colours() -> Colours {
        Colours::new(SqlServer.highlighter().expect("T-SQL has colours"))
    }

    fn replace(colours: &mut Colours, text: &mut String, range: Range<usize>, new: &str) {
        let before = Rope::from(text.as_str());
        text.replace_range(range.clone(), new);
        let after = Rope::from(text.as_str());
        let new_end = range.start + new.len();
        let edit = InputEdit {
            start_byte: range.start,
            old_end_byte: range.end,
            new_end_byte: new_end,
            start_position: before.offset_to_point(range.start),
            old_end_position: before.offset_to_point(range.end),
            new_end_position: after.offset_to_point(new_end),
        };
        colours.change(Some(edit), &after);
    }

    #[test]
    fn edits_give_the_same_as_starting_over() {
        let pieces = [
            "/*", "*/", "'", "\n", "a\nb\n", "SELECT", "", "[", "]", "\n\n",
        ];
        let mut text = String::from("SELECT 1\nFROM a\n");
        let mut edited = colours();
        edited.change(None, &Rope::from(text.as_str()));
        // Any numbers do, as long as they are the same every time.
        let mut random = 7usize;
        let mut next = |below: usize| {
            random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345) % (1 << 31);
            (random >> 8) % below
        };
        for _ in 0..2_000 {
            let start = next(text.len() + 1);
            let end = (start + next(6)).min(text.len());
            let piece = pieces[next(pieces.len())];
            replace(&mut edited, &mut text, start..end, piece);
            let mut fresh = colours();
            fresh.change(None, &Rope::from(text.as_str()));
            assert_eq!(edited.starts, fresh.starts, "{text:?}");
        }
    }

    #[test]
    fn styles_cover_the_range_without_gaps() {
        let text = "SELECT TOP 5 'é'\n/* a\nb */ FROM [t]\n";
        let mut colours = colours();
        colours.change(None, &Rope::from(text));
        let theme = HighlightTheme::default_light();
        for start in 0..text.len() {
            for end in start + 1..=text.len() {
                let mut at = start;
                for (range, _) in colours.styles(&(start..end), &*theme) {
                    assert_eq!(range.start, at);
                    assert!(range.end > range.start);
                    at = range.end;
                }
                assert_eq!(at, end);
            }
        }
        let styles = colours.styles(&(0..10), &*theme);
        let keyword = theme.style("keyword").expect("a colour for keywords");
        assert_eq!(styles[0], (0..6, keyword));
        assert_eq!(styles[2], (7..10, keyword), "TOP");
    }

    #[test]
    fn very_long_lines_have_no_colours() {
        let long = "1,".repeat(LONGEST_LINE);
        let mut colours = colours();
        colours.change(None, &Rope::from(format!("{long}\nSELECT")));
        let theme = HighlightTheme::default_light();
        let styles = colours.styles(&(0..long.len() + 7), &*theme);
        let ranges: Vec<_> = styles.into_iter().map(|(range, _)| range).collect();
        assert_eq!(ranges, [0..long.len() + 1, long.len() + 1..long.len() + 7]);
    }

    #[test]
    fn finds_a_very_long_line_anywhere() {
        let line = |length: usize| "a".repeat(length);
        let found = |text: String| has_very_long_line(&Rope::from(text));
        assert!(!found(String::new()));
        assert!(!found(format!("{}\n", line(LONGEST_LINE)).repeat(5)));
        for before in [0, 1, LONGEST_LINE - 1, LONGEST_LINE, 25_000] {
            let short = "ab\n".repeat(before / 3 + 1);
            assert!(found(format!("{short}{}\n{short}", line(LONGEST_LINE + 1))));
        }
    }

    /// Prints times instead of checking them, because machines differ. Run it
    /// with `--ignored --nocapture`.
    #[test]
    #[ignore = "measures"]
    fn times_of_a_long_script() {
        let statement = "SELECT TOP 5 [a], N'text', @x FROM dbo.Orders WITH (NOLOCK) -- why\n";
        let mut text = statement.repeat(50_000);
        let mut colours = colours();
        let start = Instant::now();
        colours.change(None, &Rope::from(text.as_str()));
        println!("{} KB, opening: {:?}", text.len() / 1024, start.elapsed());
        for (what, piece) in [("a letter", "a"), ("a line", "\n"), ("a comment", "/*")] {
            let before = Rope::from(text.as_str());
            text.insert_str(0, piece);
            let after = Rope::from(text.as_str());
            let edit = InputEdit {
                start_byte: 0,
                old_end_byte: 0,
                new_end_byte: piece.len(),
                start_position: before.offset_to_point(0),
                old_end_position: before.offset_to_point(0),
                new_end_position: after.offset_to_point(piece.len()),
            };
            let start = Instant::now();
            colours.change(Some(edit), &after);
            println!("typing {what} at the top: {:?}", start.elapsed());
        }
        let theme = HighlightTheme::default_light();
        let start = Instant::now();
        colours.styles(&(1_000_000..1_000_000 + statement.len() * 60), &*theme);
        println!("drawing 60 lines: {:?}", start.elapsed());
    }
}
