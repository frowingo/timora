//! A cursor on every line, with a click while Shift and Option are down.

use gpui_kit::{
    ClipboardItem, Entity, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent, component::input::EditorState,
};

use super::*;

pub(super) const KEYS: Modifiers = Modifiers {
    shift: true,
    alt: true,
    control: false,
    platform: false,
    function: false,
};

pub(super) struct Page {
    pub window: WindowHandle<Root>,
    pub tab: Entity<QueryTab>,
    pub editor: Entity<EditorState>,
}

impl Page {
    pub fn new(text: &str, cx: &mut TestAppContext) -> Self {
        let (window, pane) = open_pane(cx);
        let (tab, editor) = cx.update(|cx| {
            let tab = pane.read(cx).tabs[0].view.query().expect("a query");
            (tab.clone(), tab.read(cx).editor.clone())
        });
        let page = Self {
            window,
            tab,
            editor,
        };
        page.with(cx, |window, cx| {
            page.editor.update(cx, |editor, cx| {
                editor.set_value(text.to_owned(), window, cx);
                editor.focus(window, cx);
            });
        });
        page
    }

    pub fn with<R>(
        &self,
        cx: &mut TestAppContext,
        work: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        let result = cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            work(window, cx)
        });
        cx.run_until_parked();
        result.expect("the window is open")
    }

    pub fn text(&self, cx: &mut TestAppContext) -> String {
        cx.update(|cx| self.editor.read(cx).text().to_string())
    }

    pub fn selections(&self, cx: &mut TestAppContext) -> Vec<std::ops::Range<usize>> {
        let selections = cx.update(|cx| self.editor.read(cx).selections());
        selections.into_iter().map(|(range, _)| range).collect()
    }

    pub fn put(&self, offset: usize, cx: &mut TestAppContext) {
        self.with(cx, |_, cx| {
            self.editor.update(cx, |editor, cx| {
                editor.set_selected_range(offset..offset, cx)
            });
        });
    }

    /// Where a place in the text is on the screen. Leaves the cursor there.
    pub fn place(&self, offset: usize, cx: &mut TestAppContext) -> Point<Pixels> {
        self.put(offset, cx);
        self.on_screen(offset, cx)
    }

    pub fn on_screen(&self, offset: usize, cx: &mut TestAppContext) -> Point<Pixels> {
        self.with(cx, |_, cx| {
            let bounds = self.editor.read(cx).range_to_bounds(&(offset..offset));
            let bounds = bounds.expect("a visible place");
            gpui_kit::point(bounds.left(), bounds.center().y)
        })
    }

    pub fn mouse(&self, way: &[Point<Pixels>], modifiers: Modifiers, cx: &mut TestAppContext) {
        let (button, click_count) = (MouseButton::Left, 1);
        let (Some(&first), Some(&last)) = (way.first(), way.last()) else {
            return;
        };
        let mut events = vec![PlatformInput::MouseDown(MouseDownEvent {
            button,
            position: first,
            modifiers,
            click_count,
            first_mouse: false,
        })];
        events.extend(way[1..].iter().map(|position| {
            PlatformInput::MouseMove(MouseMoveEvent {
                position: *position,
                pressed_button: Some(button),
                modifiers,
            })
        }));
        events.push(PlatformInput::MouseUp(MouseUpEvent {
            button,
            position: last,
            modifiers,
            click_count,
        }));
        for event in events {
            self.with(cx, |window, cx| window.dispatch_event(event, cx));
        }
    }

    /// Puts the cursor at `from`, and clicks at `to`.
    pub fn block(&self, from: usize, to: usize, cx: &mut TestAppContext) {
        let to = self.place(to, cx);
        self.put(from, cx);
        self.mouse(&[to], KEYS, cx);
    }

    pub fn input(&self, text: &str, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| window.input(text, cx));
    }

    pub fn press(&self, key: &str, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| window.press(key, cx));
    }
}

#[gpui_kit::test]
fn a_cursor_on_every_line_types_deletes_and_pastes(cx: &mut TestAppContext) {
    let page = Page::new("12345678\n12345678\n12345678\nlast", cx);
    page.block(8, 26, cx);
    assert_eq!(page.selections(cx), [26..26, 8..8, 17..17]);
    page.input(";", cx);
    assert_eq!(page.text(cx), "12345678;\n12345678;\n12345678;\nlast");
    page.press("secondary-z", cx);
    assert_eq!(page.text(cx), "12345678\n12345678\n12345678\nlast");

    // Upwards.
    page.block(26, 8, cx);
    page.press("backspace", cx);
    assert_eq!(page.text(cx), "1234567\n1234567\n1234567\nlast");
    page.with(cx, |_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("'".into()));
    });
    page.press("secondary-v", cx);
    assert_eq!(page.text(cx), "1234567'\n1234567'\n1234567'\nlast");
    page.press("secondary-z", cx);
    assert_eq!(page.text(cx), "1234567\n1234567\n1234567\nlast");
}

#[gpui_kit::test]
fn lines_of_other_lengths_get_a_cursor_too(cx: &mut TestAppContext) {
    // From the end of a line to the end of another.
    let page = Page::new("1234\n12\n\n123456\n12345", cx);
    page.block(4, 21, cx);
    page.input(",", cx);
    assert_eq!(page.text(cx), "1234,\n12,\n,\n123456,\n12345,");
    page.press("secondary-z", cx);

    // In the middle of a line. One that is too short has it at its end.
    page.block(3, 19, cx);
    page.input("|", cx);
    assert_eq!(page.text(cx), "123|4\n12|\n|\n123|456\n123|45");
    page.press("secondary-z", cx);

    // The next click moves the end, not the start.
    page.block(3, 19, cx);
    let to = page.place(12, cx);
    page.put(3, cx);
    let far = page.place(19, cx);
    page.put(3, cx);
    page.mouse(&[far], KEYS, cx);
    page.mouse(&[to], KEYS, cx);
    assert_eq!(page.selections(cx), [12..12, 3..3, 7..7, 8..8]);
}

#[gpui_kit::test]
fn the_other_clicks_stay_as_they_are(cx: &mut TestAppContext) {
    let page = Page::new("12345678\n12345678\n12345678", cx);
    let (from, to) = (page.place(2, cx), page.place(23, cx));
    // Dragging makes a block from where the button went down.
    page.put(8, cx);
    page.mouse(&[from, to], KEYS, cx);
    assert_eq!(page.selections(cx), [2..5, 11..14, 20..23]);
    // Shift alone selects the text between.
    page.put(2, cx);
    page.mouse(&[to], Modifiers::shift(), cx);
    assert_eq!(
        page.selections(cx).as_slice(),
        std::slice::from_ref(&(2..23))
    );
    // Option alone adds one cursor.
    page.put(2, cx);
    page.mouse(&[to], Modifiers::alt(), cx);
    assert_eq!(page.selections(cx).len(), 2);
}

/// Prints how long everything takes, with a frame after it. A debug build needs far more
/// than the app.
#[gpui_kit::test]
fn ten_thousand_lines_are_possible(cx: &mut TestAppContext) {
    const LINES: usize = 10_000;
    let text = |line: &str| vec![line; LINES].join("\n");
    let page = Page::new(&text("12345678"), cx);
    let end = LINES * 9 - 1;
    page.put(8, cx);
    // The cursor stays in the first line while the user scrolls to the last one.
    let middle = page.with(cx, |_, cx| page.editor.read(cx).input_bounds().center());
    page.with(cx, |window, cx| {
        let scroll = ScrollEvent {
            position: middle,
            delta: ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-10_000_000.))),
            ..Default::default()
        };
        window.dispatch_event(PlatformInput::Scroll(scroll), cx);
    });
    let to = page.on_screen(end, cx);

    let time = |what: &str, work: &mut dyn FnMut(&mut TestAppContext), cx: &mut _| {
        let started = std::time::Instant::now();
        work(cx);
        page.with(cx, |_, _| {});
        println!("{what}: {:?}", started.elapsed());
    };
    time("opening", &mut |cx| page.mouse(&[to], KEYS, cx), cx);
    assert_eq!(page.selections(cx).len(), LINES);
    // The view stays where the click was.
    assert_eq!(page.on_screen(end, cx), to);
    time("typing", &mut |cx| page.input(";", cx), cx);
    assert_eq!(page.text(cx), text("12345678;"));
    time("typing again", &mut |cx| page.input("'", cx), cx);
    time("deleting", &mut |cx| page.press("backspace", cx), cx);
    assert_eq!(page.text(cx), text("12345678;"));
    time("undoing", &mut |cx| page.press("secondary-z", cx), cx);
}
