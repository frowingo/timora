//! What a tab knows about the language of its query.

use super::{tabs::text, *};

const RISKY: &str = "SELECT 1;\nDELETE FROM orders;";

#[gpui_kit::test]
fn a_change_of_every_row_is_asked_about_first(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    run(&ui, RISKY, cx);
    let (title, _) = ui.question(cx).expect("a question");
    assert_eq!(title, "Run without WHERE?");
    ui.answer("Cancel", cx);
    assert_eq!(ui.question(cx), None);
    assert!(queries(&setup).is_empty(), "nothing reached the server");

    // Leaving the question is the same answer.
    ui.click("run-query", cx);
    assert!(ui.question(cx).is_some());
    ui.escape(cx);
    assert!(queries(&setup).is_empty());

    ui.click("run-query", cx);
    ui.answer("Run Anyway", cx);
    ui.wait_until("the query", cx, |_| queries(&setup) == [RISKY]);
}

#[gpui_kit::test]
fn a_change_of_some_rows_just_runs(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    let query = "DELETE FROM orders WHERE id = 1";
    run(&ui, query, cx);
    assert_eq!(ui.question(cx), None);
    ui.wait_until("the query", cx, |_| queries(&setup) == [query]);
}

#[gpui_kit::test]
fn only_what_runs_is_checked(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    write(&ui, "DELETE FROM orders;\nSELECT 1", cx);
    ui.with(cx, |window, cx| {
        window.press("secondary-end", cx);
        window.press("shift-home", cx);
    });
    ui.click("run-query", cx);
    assert_eq!(ui.question(cx), None);
    ui.wait_until("the query", cx, |_| queries(&setup) == ["SELECT 1"]);
}

#[gpui_kit::test]
fn sql_is_laid_out_and_can_be_undone(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    let typed = "select id, note from orders where id = 1 and note = 'a  b'";
    write(&ui, typed, cx);
    ui.command(Beautify, cx);
    cx.run_until_parked();
    let shown = text(&ui, cx);
    assert!(shown.starts_with("SELECT"), "{shown}");
    assert!(shown.contains("\nWHERE"), "{shown}");
    assert!(shown.contains("'a  b'"), "{shown}");
    ui.with(cx, |window, cx| window.press("secondary-z", cx));
    assert_eq!(text(&ui, cx), typed);
}
