//! Folding the arrays and objects of JSON.

use super::{
    columns::{KEYS, Page},
    *,
};
use crate::query::{folding::json_ranges, kind::Kind};

const TEXT: &str = "{\n  \"a\": [\n    1,\n    \"needle\"\n  ],\n  \"b\": {\n    \"c\": 2\n  }\n}";

impl Page {
    fn json(text: &str, cx: &mut TestAppContext) -> Self {
        let page = Self::new(text, cx);
        page.choose(Kind::Json, cx);
        page
    }

    fn choose(&self, kind: Kind, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| {
            self.tab
                .update(cx, |tab, cx| tab.set_kind(kind, window, cx));
        });
        // The editor asks for the ranges when it draws.
        self.with(cx, |_, _| {});
    }

    fn fold(&self, row: usize, cx: &mut TestAppContext) {
        let folded = self.with(cx, |_, cx| {
            self.editor
                .update(cx, |editor, cx| editor.set_folded(row, true, cx))
        });
        assert!(folded, "line {row} folds");
    }

    fn folded(&self, cx: &mut TestAppContext) -> Vec<usize> {
        self.with(cx, |_, _| {});
        cx.update(|cx| {
            let folded = self.editor.read(cx).display_map().folded_ranges();
            folded.iter().map(|range| range.start_line).collect()
        })
    }

    fn foldable(&self, cx: &mut TestAppContext) -> Vec<(usize, usize)> {
        self.with(cx, |_, _| {});
        cx.update(|cx| {
            let ranges = self.editor.read(cx).fold_candidates().iter();
            ranges
                .map(|range| (range.start_line, range.end_line))
                .collect()
        })
    }
}

#[gpui_kit::test]
fn only_json_folds_and_a_change_of_the_type_counts(cx: &mut TestAppContext) {
    let page = Page::new(TEXT, cx);
    assert!(page.foldable(cx).is_empty());
    page.choose(Kind::Json, cx);
    assert_eq!(page.foldable(cx), [(0, 8), (1, 4), (5, 7)]);
    page.fold(1, cx);
    page.choose(Kind::Text, cx);
    assert!(page.folded(cx).is_empty());
    let folds = page.with(cx, |_, cx| {
        page.editor
            .update(cx, |editor, cx| editor.set_folded(1, true, cx))
    });
    assert!(!folds, "a text does not fold");
    page.choose(Kind::Json, cx);
    page.fold(5, cx);
    assert_eq!(page.folded(cx), [5]);
}

#[gpui_kit::test]
fn a_click_on_the_arrow_folds_and_one_on_the_dots_opens(cx: &mut TestAppContext) {
    let page = Page::json(TEXT, cx);
    // The end of the second line.
    let end = TEXT.find("[\n").unwrap() + 1;
    let place = page.on_screen(end, cx);
    let start = page.on_screen(TEXT.find("  \"a\"").unwrap(), cx);
    let last = page.on_screen(TEXT.len(), cx);
    // The arrow is somewhere between the number and the text.
    let click = |x: gpui_kit::Pixels, cx: &mut TestAppContext| {
        page.mouse(&[gpui_kit::point(x, place.y)], Default::default(), cx);
    };
    for step in 1..12 {
        click(start.x - px(2.) * step as f32, cx);
        if !page.folded(cx).is_empty() {
            break;
        }
    }
    assert_eq!(page.folded(cx), [1]);
    assert!(page.on_screen(TEXT.len(), cx).y < last.y);
    click(place.x + px(8.), cx);
    assert!(page.folded(cx).is_empty());
    assert_eq!(page.text(cx), TEXT);
}

#[gpui_kit::test]
fn folded_text_is_copied_saved_and_edited_in_full(cx: &mut TestAppContext) {
    let page = Page::json(TEXT, cx);
    page.fold(0, cx);
    page.press("secondary-a", cx);
    page.press("secondary-c", cx);
    let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some(TEXT));
    // This is the text that a file gets.
    assert_eq!(page.text(cx), TEXT);
    // Typing in a folded line opens it.
    page.put(1, cx);
    page.input(" ", cx);
    assert!(page.folded(cx).is_empty());
    assert_eq!(page.text(cx), TEXT.replacen('{', "{ ", 1));
    page.press("secondary-z", cx);
    assert_eq!(page.text(cx), TEXT);
    // Typing somewhere else leaves what is folded.
    page.fold(1, cx);
    page.put(TEXT.find('2').unwrap(), cx);
    page.input("1", cx);
    page.input("\n", cx);
    assert_eq!(page.folded(cx), [1]);
}

#[gpui_kit::test]
fn a_search_opens_what_hides_a_match(cx: &mut TestAppContext) {
    let page = Page::json(TEXT, cx);
    page.fold(0, cx);
    page.fold(1, cx);
    page.fold(5, cx);
    page.with(cx, |_, cx| {
        page.editor
            .update(cx, |editor, cx| editor.set_search_query("needle", true, cx));
    });
    assert_eq!(page.folded(cx), [5]);
    // What the user folds again stays that way until the search goes on.
    page.fold(1, cx);
    page.with(cx, |_, cx| {
        page.editor
            .update(cx, |editor, cx| editor.set_search_query("e", true, cx));
    });
    assert_eq!(page.folded(cx), [5]);
}

#[gpui_kit::test]
fn cursors_on_every_line_open_what_is_folded(cx: &mut TestAppContext) {
    let page = Page::json(TEXT, cx);
    page.fold(1, cx);
    page.fold(5, cx);
    let first = TEXT.find('\n').unwrap();
    let bracket = TEXT.find("],").unwrap() + 2;
    let to = page.on_screen(bracket, cx);
    page.put(first, cx);
    page.mouse(&[to], KEYS, cx);
    // The other one is not between them.
    assert_eq!(page.folded(cx), [5]);
    assert_eq!(page.selections(cx).len(), 5);
    page.input(" ", cx);
    let text = page.text(cx);
    assert!(text.lines().take(5).all(|line| line.ends_with(' ')));
    assert!(text.lines().skip(5).all(|line| !line.ends_with(' ')));
}

#[gpui_kit::test]
fn edits_give_the_same_as_starting_over(cx: &mut TestAppContext) {
    let page = Page::json(TEXT, cx);
    let pieces = ["[", "]", "{", "}", "\"", "\n", "\n\n", "1", "", "[\n1\n]"];
    let mut random = 7usize;
    let mut next = |below: usize| {
        random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345) % (1 << 31);
        (random >> 8) % below
    };
    for _ in 0..300 {
        page.with(cx, |window, cx| {
            page.editor.update(cx, |editor, cx| {
                let length = editor.text().len();
                // Up to three places at once.
                let places = (0..1 + next(3)).map(|_| {
                    let start = next(length + 1);
                    (start..(start + next(4)).min(length), false)
                });
                let places = places.collect();
                editor.set_selections(places, cx);
                editor.replace(pieces[next(pieces.len())], window, cx);
            });
        });
        cx.update(|cx| {
            let editor = page.editor.read(cx);
            let fresh = json_ranges(editor.text());
            assert_eq!(editor.fold_candidates(), fresh, "{}", editor.text());
        });
    }
}

/// Prints how long it takes. A debug build needs far more than the app.
#[gpui_kit::test]
fn large_json_folds(cx: &mut TestAppContext) {
    let item = "  {\n    \"id\": 1,\n    \"tags\": [\n      \"a\",\n      \"b\"\n    ]\n  },\n";
    for megabytes in [1, 4, 10] {
        let count = (megabytes << 20) / item.len();
        let text = format!("[\n{}  1\n]", item.repeat(count));
        let rope = gpui_kit::component::Rope::from(text.as_str());
        let started = std::time::Instant::now();
        json_ranges(&rope);
        println!(
            "{megabytes} MB, finding the ranges: {:?}",
            started.elapsed()
        );
        let page = Page::new("", cx);
        page.with(cx, |window, cx| {
            page.tab.update(cx, |tab, cx| {
                tab.set_kind(Kind::Json, window, cx);
                tab.set_text(text, window, cx);
            });
        });
        let time = |what: &str, work: &mut dyn FnMut(&mut TestAppContext), cx: &mut _| {
            let started = std::time::Instant::now();
            work(cx);
            page.with(cx, |_, _| {});
            println!("{megabytes} MB, {what}: {:?}", started.elapsed());
        };
        for (what, kind) in [("text", Kind::Text), ("JSON", Kind::Json)] {
            time(what, &mut |cx| page.choose(kind, cx), cx);
            page.put(4, cx);
            time("typing", &mut |cx| page.input(" ", cx), cx);
            time("a new line", &mut |cx| page.input("\n", cx), cx);
            time("a frame", &mut |_| {}, cx);
        }
        let foldable = page.foldable(cx);
        assert_eq!(foldable.len(), count * 2 + 1);
        time("folding", &mut |cx| page.fold(foldable[1].0, cx), cx);
        time("folding all", &mut |cx| page.fold(0, cx), cx);
        time("a frame of that", &mut |_| {}, cx);
        time("typing while folded", &mut |cx| page.input(" ", cx), cx);
    }
}
