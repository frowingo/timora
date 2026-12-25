//! Queries from the history, and the JSON of cells.

use super::{
    tabs::{kind, text, titles},
    *,
};

/// The rows of the history, as a screen reader names them.
fn history(ui: &Ui, cx: &mut TestAppContext) -> Vec<String> {
    let rows = labels(ui, Role::ListItem, cx).into_iter();
    // The messages of a run are a list too.
    rows.filter(|row| row.ends_with(", server")).collect()
}

fn click_label(ui: &Ui, role: Role, label: &str, cx: &mut TestAppContext) {
    ui.with(cx, |window, cx| {
        let found = window.find_all_by_role(role);
        let item = found.iter().find(|item| item.label() == Some(label));
        let center = item.expect(label).bounds().center();
        click_at(center, window, cx);
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_query_that_ran_can_be_opened_again(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    for text in ["print one", "print two", "print one"] {
        run(&ui, text, cx);
        wait_for_status(&ui, "Completed", cx);
    }
    ui.click("show-history", cx);
    let both = ["print one, master, server", "print two, master, server"];
    assert_eq!(history(&ui, cx), both);
    // It is still in its tab.
    click_label(&ui, Role::ListItem, both[0], cx);
    assert_eq!(titles(&ui, cx), ["Query 1"]);
    ui.quit(cx);

    let ui = setup.open(cx);
    ui.click("show-history", cx);
    ui.wait_until("the history", cx, |window| {
        window.find_all_by_role(Role::ListItem).len() == 2
    });
    let ran = setup.driver.state().asked.len();
    click_label(&ui, Role::ListItem, both[1], cx);
    assert_eq!(titles(&ui, cx), ["Query 1", "Query 2"]);
    assert_eq!(text(&ui, cx), "print two");
    assert_eq!(ui.label("choose-database", cx).unwrap(), "Database: master");
    assert_eq!(setup.driver.state().asked.len(), ran, "it must not run");
    // It is in the history, so nothing would be lost.
    ui.with(cx, |window, cx| window.press("secondary-w", cx));
    assert_eq!(titles(&ui, cx), ["Query 1"]);

    ui.command(crate::workspace::ShowHistory, cx);
    ui.with(cx, |window, cx| window.input("TWO mast", cx));
    ui.wait(cx);
    assert_eq!(history(&ui, cx), both[1..]);

    ui.click("clear-history", cx);
    assert_eq!(ui.question(cx).unwrap().0, "Clear the history?");
    ui.answer("Clear", cx);
    assert!(history(&ui, cx).is_empty());
    ui.quit(cx);
    let ui = setup.open(cx);
    ui.click("show-history", cx);
    cx.run_until_parked();
    assert!(history(&ui, cx).is_empty());
}

#[gpui_kit::test]
fn a_query_of_a_deleted_connection_can_be_read(cx: &mut TestAppContext) {
    let (_setup, ui, connection) = setup(cx);
    run(&ui, "print one", cx);
    wait_for_status(&ui, "Completed", cx);
    ui.choose(&connection, "Delete…", cx);
    ui.answer("Delete", cx);
    cx.run_until_parked();
    write(&ui, "other", cx);
    ui.click("show-history", cx);
    click_label(&ui, Role::ListItem, "print one, master, server", cx);
    assert_eq!(text(&ui, cx), "print one");
    assert_eq!(kind(&ui, cx), "SQL");
}

#[gpui_kit::test]
fn json_in_a_cell_opens_in_a_tab(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    let script =
        "columns id,data\nrow {\"a\":[1]},[Order Details]\nrow 2,{\"b\":2}\nrow {bad},{\"c\" 3}";
    run(&ui, script, cx);
    wait_for_status(&ui, "Completed", cx);
    let click = |ui: &Ui, cell: &str, cx: &mut TestAppContext| {
        // Its text starts at the left.
        let center = cell_center(ui, cell, cx);
        ui.with(cx, |window, cx| {
            let cells = window.find_all_by_role(Role::GridCell);
            let cell = cells.iter().find(|found| found.label() == Some(cell));
            let left = cell.unwrap().bounds().left() + px(16.);
            click_at(gpui_kit::point(left, center.y), window, cx);
        });
        cx.run_until_parked();
    };

    // Not JSON, so a click only selects.
    click(&ui, "[Order Details]", cx);
    assert_eq!(titles(&ui, cx), ["Query 1"]);
    click(&ui, "{\"a\":[1]}", cx);
    assert_eq!(titles(&ui, cx), ["Query 1", "JSON 1"]);
    assert_eq!(kind(&ui, cx), "JSON");
    let formatted = text(&ui, cx);
    assert!(formatted.starts_with("{\n  \"a\": ["), "{formatted}");

    let go_back = |ui: &Ui, cx: &mut TestAppContext| {
        click_label(ui, Role::Tab, "Query 1", cx);
    };
    // The same again goes to the tab that has it.
    go_back(&ui, cx);
    click(&ui, "{\"a\":[1]}", cx);
    assert_eq!(titles(&ui, cx), ["Query 1", "JSON 1"]);
    // The database still has it, so closing the tab asks nothing.
    ui.with(cx, |window, cx| window.press("secondary-w", cx));
    assert_eq!(titles(&ui, cx), ["Query 1"]);

    // With the keyboard, and with the menu.
    click(&ui, "2", cx);
    ui.with(cx, |window, cx| {
        window.press("right", cx);
        window.press("enter", cx);
    });
    cx.run_until_parked();
    assert_eq!(text(&ui, cx), "{\n  \"b\": 2\n}");
    go_back(&ui, cx);
    right_click(&ui, "{\"c\" 3}", cx);
    click_label(&ui, Role::MenuItem, "Open as JSON", cx);
    assert_eq!(titles(&ui, cx), ["Query 1", "JSON 1", "JSON 2"]);
    assert_eq!(text(&ui, cx), "{\"c\" 3}", "shown as it is");
}
