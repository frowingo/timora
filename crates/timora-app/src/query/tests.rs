use gpui_kit::{
    Entity, TestAppContext, WindowHandle, base::Root, px, size, test::TestWindowExt as _,
};

use super::*;

/// Titles of the open tabs, with the active one in brackets.
fn tabs(pane: &QueryPane) -> Vec<String> {
    pane.tabs
        .iter()
        .enumerate()
        .map(|(index, tab)| match index == pane.active {
            true => format!("[{}]", tab.title()),
            false => tab.title().to_string(),
        })
        .collect()
}

fn open_pane(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<QueryPane>) {
    cx.update(gpui_kit::init);
    let mut pane = None;
    let window = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let view = cx.new(|cx| QueryPane::new(window, cx));
        pane = Some(view.clone());
        Root::new(view, window, cx)
    });
    (window, pane.expect("the window ran its builder"))
}

#[test]
fn closing_a_tab_keeps_the_active_one_in_place() {
    // Tabs 0..4 with 2 active.
    assert_eq!(active_after_close(2, 0, 3), 1, "closed on the left");
    assert_eq!(active_after_close(2, 3, 3), 2, "closed on the right");
    assert_eq!(active_after_close(2, 2, 3), 2, "right neighbour takes over");
    assert_eq!(active_after_close(3, 3, 3), 2, "no right neighbour");
}

#[gpui_kit::test]
fn tabs_open_and_close_with_the_mouse(cx: &mut TestAppContext) {
    let (window, pane) = open_pane(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(tabs(pane.read(cx)), ["[Query 1]"]);

        window.click("new-query", cx);
        window.click("new-query", cx);
        assert_eq!(tabs(pane.read(cx)), ["Query 1", "Query 2", "[Query 3]"]);

        window.click(("close-query", 1usize), cx);
        assert_eq!(tabs(pane.read(cx)), ["Query 2", "[Query 3]"]);
    })
    .expect("the window is open");
}

#[gpui_kit::test]
fn closing_the_last_tab_opens_an_empty_one(cx: &mut TestAppContext) {
    let (window, pane) = open_pane(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("SELECT 1", cx);
        assert_eq!(pane.read(cx).tabs[0].editor.read(cx).value(), "SELECT 1");

        window.click(("close-query", 1usize), cx);
        assert_eq!(tabs(pane.read(cx)), ["[Query 2]"]);
        assert_eq!(pane.read(cx).tabs[0].editor.read(cx).value(), "");
    })
    .expect("the window is open");
}

#[gpui_kit::test]
fn each_tab_keeps_its_own_text(cx: &mut TestAppContext) {
    let (window, pane) = open_pane(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("first", cx);
        window.click("new-query", cx);
        window.input("second", cx);

        let texts: Vec<_> = pane
            .read(cx)
            .tabs
            .iter()
            .map(|tab| tab.editor.read(cx).value().to_string())
            .collect();
        assert_eq!(texts, ["first", "second"]);
    })
    .expect("the window is open");
}
