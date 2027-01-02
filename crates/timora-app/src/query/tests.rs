use std::sync::{Arc, atomic::Ordering};

use gpui_kit::{
    App, Entity, Role, TestAppContext, WindowHandle,
    base::Root,
    px, size,
    test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _},
};
use secrecy::ExposeSecret as _;
use timora_drivers::SqlServer;

use super::*;
use crate::{
    connections::{ConnectionFile, SavedConnection},
    testing::{Setup, Ui, click_at, container},
};

mod columns;
mod completion;
mod cosmos;
mod edit;
mod folding;
mod language;
mod mongo;
mod past;
mod postgres;
mod sorting;
mod tabs;

/// Titles of the open tabs, with the active one in brackets.
fn tabs(pane: &Entity<QueryPane>, cx: &App) -> Vec<String> {
    let pane = pane.read(cx);
    pane.tabs
        .iter()
        .enumerate()
        .map(|(index, tab)| match index == pane.active {
            true => format!("[{}]", tab.view.title(cx)),
            false => tab.view.title(cx).to_string(),
        })
        .collect()
}

fn text_of(tab: &OpenTab, cx: &App) -> String {
    let query = tab.view.query().expect("a query");
    query.read(cx).text(cx).to_string()
}

fn open_pane(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<QueryPane>) {
    cx.update(gpui_kit::init);
    let connections = Setup::new().connections(cx);
    let mut pane = None;
    let window = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let explorer = cx.new(|cx| Explorer::new(connections.clone(), cx));
        let tabs = TabFolder::open(None);
        let view = cx.new(|cx| QueryPane::new(connections, &explorer, tabs, window, cx));
        pane = Some(view.clone());
        Root::new(view, window, cx)
    });
    let pane = pane.expect("the window ran its builder");
    cx.update_window(window.into(), |_, window, cx| {
        pane.update(cx, |pane, cx| pane.open(window, cx));
    })
    .expect("the window is open");
    (window, pane)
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
        assert_eq!(tabs(&pane, cx), ["[Query 1]"]);

        window.click("new-query", cx);
        window.click("new-query", cx);
        assert_eq!(tabs(&pane, cx), ["Query 1", "Query 2", "[Query 3]"]);

        window.click(("close-query", 1usize), cx);
        assert_eq!(tabs(&pane, cx), ["Query 2", "[Query 3]"]);
    })
    .expect("the window is open");
}

#[gpui_kit::test]
fn closing_the_last_tab_shows_the_start_screen(cx: &mut TestAppContext) {
    let (window, pane) = open_pane(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("SELECT 1", cx);
        assert_eq!(text_of(&pane.read(cx).tabs[0], cx), "SELECT 1");

        window.click(("close-query", 1usize), cx);
        window.render_frame(cx);
        let answer = window.within("surface").find_by_label("Don’t Save");
        click_at(answer.bounds().center(), window, cx);
        assert!(tabs(&pane, cx).is_empty());

        window.render_frame(cx);
        assert!(pane.read(cx).start_focus.is_focused(window));
        window.click("start-query", cx);
        assert_eq!(tabs(&pane, cx), ["[Query 1]"]);
        assert_eq!(text_of(&pane.read(cx).tabs[0], cx), "");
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
            .map(|tab| text_of(tab, cx))
            .collect();
        assert_eq!(texts, ["first", "second"]);
    })
    .expect("the window is open");
}

/// The window with a saved connection called `server`, chosen for the query.
fn setup(cx: &mut TestAppContext) -> (Setup, Ui, SavedConnection) {
    let setup = Setup::new();
    for name in ["master", "shop"] {
        let databases = &mut setup.driver.state().databases;
        databases.insert(name.into(), Default::default());
    }
    let ui = setup.open(cx);
    ui.click("start-query", cx);
    ui.fill_form("server", cx);
    ui.click("save-connection", cx);
    ui.pick("choose-connection", "server", cx);
    ui.wait_until("the databases", cx, |_| {
        setup.driver.state().asked.contains(&"databases".into())
    });
    wait_for_label(&ui, "choose-database", "Database: master", cx);
    let [saved] = setup.saved().try_into().unwrap();
    (setup, ui, saved)
}

/// The names of the columns, without the one for the numbers of the rows.
fn column_names(ui: &Ui, cx: &mut TestAppContext) -> Vec<String> {
    let names = labels(ui, Role::ColumnHeader, cx);
    names.into_iter().filter(|name| !name.is_empty()).collect()
}

/// Replaces the text of the active query.
fn write(ui: &Ui, text: &str, cx: &mut TestAppContext) {
    ui.with(cx, |window, cx| {
        let editor = window.find_all_by_role(Role::MultilineTextInput);
        let center = editor.first().expect("an editor").bounds().center();
        click_at(center, window, cx);
        window.press("secondary-a", cx);
        window.input(text, cx);
    });
}

fn run(ui: &Ui, text: &str, cx: &mut TestAppContext) {
    write(ui, text, cx);
    ui.click("run-query", cx);
}

fn wait_for_label(ui: &Ui, id: &'static str, label: &str, cx: &mut TestAppContext) {
    let started = std::time::Instant::now();
    loop {
        let shown = ui.label(id, cx);
        if shown.as_deref() == Some(label) {
            return;
        }
        assert!(
            started.elapsed().as_secs() < 20,
            "{shown:?} instead of {label:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Waits until the status starts like this. The time follows.
fn wait_for_status(ui: &Ui, start: &str, cx: &mut TestAppContext) -> String {
    let started = std::time::Instant::now();
    loop {
        let shown = ui.label("query-status", cx).unwrap_or_default();
        if shown.starts_with(start) {
            return shown;
        }
        assert!(
            started.elapsed().as_secs() < 20,
            "{shown:?} instead of {start:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn wait_until_asked(setup: &Setup, ui: &Ui, request: &str, cx: &mut TestAppContext) {
    ui.wait_until(request, cx, |_| {
        setup
            .driver
            .state()
            .asked
            .iter()
            .any(|name| name == request)
    });
}

fn wait_until_cancelled(setup: &Setup, ui: &Ui, request: &str, cx: &mut TestAppContext) {
    ui.wait_until(request, cx, |_| {
        setup
            .driver
            .state()
            .cancelled
            .iter()
            .any(|name| name == request)
    });
}

fn labels(ui: &Ui, role: Role, cx: &mut TestAppContext) -> Vec<String> {
    ui.with(cx, |window, _| {
        let found = window.find_all_by_role(role);
        found
            .iter()
            .filter_map(|item| item.label().map(str::to_owned))
            .collect()
    })
}

fn cells(ui: &Ui, cx: &mut TestAppContext) -> Vec<String> {
    labels(ui, Role::GridCell, cx)
}

fn messages(ui: &Ui, cx: &mut TestAppContext) -> Vec<String> {
    labels(ui, Role::ListItem, cx)
}

fn show(ui: &Ui, output: &str, cx: &mut TestAppContext) {
    ui.with(cx, |window, cx| {
        let tabs = window.find_all_by_role(Role::Tab);
        let tab = tabs.iter().find(|tab| tab.label() == Some(output));
        let center = tab.expect(output).bounds().center();
        click_at(center, window, cx);
    });
}

fn queries(setup: &Setup) -> Vec<String> {
    let state = setup.driver.state();
    let queries = state.asked.iter();
    queries
        .filter_map(|name| name.strip_prefix("query ").map(str::to_owned))
        .collect()
}

#[gpui_kit::test]
fn a_query_shows_its_rows_and_messages(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);

    run(&ui, "print hello\ncolumns id,name\nrow 1,NULL\nrow 2,", cx);
    let status = wait_for_status(&ui, "Completed · 2 rows · ", cx);
    assert!(status.ends_with(" s"), "{status}");
    assert_eq!(column_names(&ui, cx), ["id", "name"]);
    assert_eq!(cells(&ui, cx), ["1", "NULL", "2", ""]);

    show(&ui, "Messages", cx);
    assert_eq!(messages(&ui, cx), ["hello"]);
}

#[gpui_kit::test]
fn without_a_connection_or_a_text_nothing_runs(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.click("start-query", cx);
    run(&ui, "rows 1", cx);
    let hint = "Choose a connection to run this query on.";
    assert_eq!(ui.label("query-notice", cx).as_deref(), Some(hint));

    let (setup, ui, _) = self::setup(cx);
    run(&ui, " ", cx);
    let hint = "There is no query to run.";
    assert_eq!(ui.label("query-notice", cx).as_deref(), Some(hint));
    assert!(queries(&setup).is_empty());
}

#[gpui_kit::test]
fn shortcuts_run_the_selection_and_cancel(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    write(&ui, "print first\nprint second\nbroken", cx);
    ui.with(cx, |window, cx| window.press("shift-home", cx));
    ui.with(cx, |window, cx| window.press("secondary-enter", cx));

    wait_for_status(&ui, "Failed · ", cx);
    assert_eq!(queries(&setup), ["broken"]);
    // The line in the editor, not in the selection.
    assert_eq!(messages(&ui, cx), ["Error 102, line 3: Incorrect: broken"]);

    setup.driver.state().held.insert("wait a".into());
    write(&ui, "wait a", cx);
    ui.with(cx, |window, cx| window.press("f5", cx));
    wait_until_asked(&setup, &ui, "wait a", cx);
    ui.with(cx, |window, cx| window.press("secondary-.", cx));
    wait_for_status(&ui, "Cancelled · ", cx);
}

#[gpui_kit::test]
fn all_results_can_be_reached(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    run(
        &ui,
        "columns a\nrow 1\ncolumns b\ncolumns c\nrow 3\nrow 4",
        cx,
    );
    wait_for_status(&ui, "Completed · 3 rows in 3 results · ", cx);

    assert_eq!(cells(&ui, cx), ["1"]);
    show(&ui, "Result 2", cx);
    assert_eq!(column_names(&ui, cx), ["b"]);
    assert!(cells(&ui, cx).is_empty());
    show(&ui, "Result 3", cx);
    assert_eq!(cells(&ui, cx), ["3", "4"]);

    // The next run starts over.
    run(&ui, "columns a\nrow 5", cx);
    wait_for_status(&ui, "Completed · 1 row · ", cx);
    assert_eq!(cells(&ui, cx), ["5"]);
}

#[gpui_kit::test]
fn rows_before_an_error_stay(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    run(&ui, "columns a\nrow 1\nbroken", cx);

    wait_for_status(&ui, "Failed · 1 row · ", cx);
    assert_eq!(messages(&ui, cx), ["Error 102, line 3: Incorrect: broken"]);
    show(&ui, "Results", cx);
    assert_eq!(cells(&ui, cx), ["1"]);
}

#[gpui_kit::test]
fn the_row_limit_is_stated_and_only_visible_rows_are_drawn(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    run(&ui, "columns a\nrows 5000", cx);

    wait_for_status(&ui, "Completed · 1,000 rows · ", cx);
    assert_eq!(
        ui.label("result-limit", cx).as_deref(),
        Some("Only the first 1,000 rows are shown.")
    );
    let drawn = cells(&ui, cx).len();
    assert!((1..100).contains(&drawn), "{drawn} rows are drawn");
    show(&ui, "Messages", cx);
    assert_eq!(
        messages(&ui, cx),
        ["Only the first 1,000 rows are shown. Any results after them are left out."]
    );
}

#[gpui_kit::test]
fn rows_arrive_while_the_query_runs_and_cancelling_keeps_them(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    setup.driver.state().held.insert("wait a".into());

    run(&ui, "columns a\nrow 1\nwait a", cx);
    wait_for_status(&ui, "Running · 1 row · ", cx);
    assert_eq!(cells(&ui, cx), ["1"]);

    ui.click("cancel-query", cx);
    wait_until_cancelled(&setup, &ui, "wait a", cx);
    wait_for_status(&ui, "Cancelled · 1 row · ", cx);
    assert_eq!(cells(&ui, cx), ["1"]);
    assert!(!ui.has("query-notice", cx), "the session is kept");
    assert_eq!(setup.driver.sessions.load(Ordering::SeqCst), 1);

    run(&ui, "print again", cx);
    wait_for_status(&ui, "Completed · ", cx);
}

#[gpui_kit::test]
fn a_lost_session_is_replaced_but_the_query_is_not_repeated(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    ui.pick("choose-database", "shop", cx);
    wait_for_label(&ui, "choose-database", "Database: shop", cx);

    run(&ui, "columns a\nrow 1\nlose", cx);
    wait_for_status(&ui, "Failed · 1 row · ", cx);
    wait_for_label(&ui, "query-notice", "Session reset", cx);
    ui.wait_until("the new session", cx, |_| {
        setup.driver.sessions.load(Ordering::SeqCst) == 1
    });
    assert_eq!(queries(&setup).len(), 1);

    run(&ui, "print again", cx);
    wait_for_status(&ui, "Completed · ", cx);
    assert_eq!(
        ui.label("choose-database", cx).as_deref(),
        Some("Database: shop")
    );
}

#[gpui_kit::test]
fn a_lost_session_that_cannot_be_replaced_is_reported(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    setup.driver.state().down = true;
    run(&ui, "lose", cx);
    wait_for_label(&ui, "query-notice", "Couldn’t reach the server", cx);
    assert_eq!(queries(&setup), ["lose"]);

    // The next run connects again.
    setup.driver.state().down = false;
    run(&ui, "print again", cx);
    wait_for_status(&ui, "Completed · ", cx);
    assert!(!ui.has("query-notice", cx));
}

#[gpui_kit::test]
fn a_lost_session_can_be_opened_again_without_a_run(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    setup.driver.state().down = true;
    run(&ui, "columns a\nrow 1\nlose", cx);
    wait_for_label(&ui, "query-notice", "Couldn’t reach the server", cx);

    // It is still away.
    ui.click("connect-again", cx);
    wait_for_label(&ui, "query-notice", "Couldn’t reach the server", cx);

    setup.driver.state().down = false;
    ui.click("connect-again", cx);
    ui.wait_until("the new session", cx, |_| {
        setup.driver.sessions.load(Ordering::SeqCst) == 1
    });
    ui.with(cx, |_, _| {});
    assert!(!ui.has("query-notice", cx));
    assert_eq!(queries(&setup).len(), 1, "the query does not run again");
    show(&ui, "Results", cx);
    assert_eq!(cells(&ui, cx), ["1"], "what arrived stays");
}

#[gpui_kit::test]
fn a_lost_connection_says_whether_changes_may_be_saved(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    let lost = "Error: The connection to the server was lost.";
    run(&ui, "lose", cx);
    wait_for_status(&ui, "Failed · ", cx);
    assert_eq!(messages(&ui, cx), [lost]);

    run(&ui, "change\nlose", cx);
    wait_for_status(&ui, "Failed · ", cx);
    assert_eq!(
        messages(&ui, cx),
        [format!(
            "{lost} Changes this query made may or may not be saved."
        )]
    );
}

#[gpui_kit::test]
fn a_value_that_is_too_long_is_shown_and_exported_completely(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    run(&ui, "columns a\nlong [1, 2\ncolumns b\nrow 1", cx);
    wait_for_status(&ui, "Completed · 2 rows in 2 results · ", cx);
    assert_eq!(cells(&ui, cx), ["[1, 2"]);
    let note = "Only the start of 1 long value is loaded. An export has all of it.";
    assert_eq!(ui.label("result-limit", cx).as_deref(), Some(note));

    // It is a link, because it starts like JSON.
    ui.click(("open-json", 0usize), cx);
    let long = "This value is too long to open. Export the result to get all of it.";
    wait_for_label(&ui, "query-notice", long, cx);

    let center = cell_center(&ui, "[1, 2", cx);
    ui.with(cx, |window, cx| {
        click_at(center + gpui_kit::point(px(40.), px(0.)), window, cx);
        window.press("secondary-c", cx);
    });
    assert_copied(&ui, "[1, 2", cx);
    let copied = "Values that are too long are not loaded completely, so only their start was \
                  copied. Export the result to get all of them.";
    wait_for_label(&ui, "query-notice", copied, cx);

    let path = setup.folder.path().join("a.csv");
    ui.pick("export-result", "CSV…", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 1 row to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    let bytes = std::fs::read_to_string(&path).unwrap();
    assert_eq!(bytes, "\u{feff}a\r\n\"[1, 2 and the end\"\r\n");

    show(&ui, "Result 2", cx);
    assert!(!ui.has("result-limit", cx));
}

#[gpui_kit::test]
fn rows_that_are_too_large_together_are_stated(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    run(&ui, "columns a\nheavy 5", cx);
    wait_for_status(&ui, "Completed · 3 rows · ", cx);
    assert_eq!(
        ui.label("result-limit", cx).as_deref(),
        Some("Only the first 3 rows are shown, because they take a lot of memory.")
    );
}

#[gpui_kit::test]
fn the_database_shown_is_the_one_the_server_uses(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    run(&ui, "use shop", cx);
    wait_for_label(&ui, "choose-database", "Database: shop", cx);

    let message = "The server is busy".to_owned();
    setup
        .driver
        .state()
        .failing
        .insert("use master".into(), message);
    ui.pick("choose-database", "master", cx);
    wait_for_label(&ui, "query-notice", "Couldn’t change the database", cx);
    assert_eq!(
        ui.label("choose-database", cx).as_deref(),
        Some("Database: shop")
    );

    // A new tab runs in the same place, on a session of its own.
    ui.click("new-query", cx);
    assert_eq!(
        ui.label("choose-database", cx).as_deref(),
        Some("Database: shop")
    );
    assert_eq!(setup.driver.sessions.load(Ordering::SeqCst), 1);
    run(&ui, "print hello", cx);
    wait_for_status(&ui, "Completed · ", cx);
    assert_eq!(setup.driver.sessions.load(Ordering::SeqCst), 2);
    assert_eq!(
        ui.label("choose-database", cx).as_deref(),
        Some("Database: shop")
    );
}

#[gpui_kit::test]
fn closing_a_tab_cancels_its_query(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    setup.driver.state().held.insert("wait a".into());
    run(&ui, "wait a", cx);
    wait_until_asked(&setup, &ui, "wait a", cx);

    ui.click(("close-query", 1usize), cx);
    let (_, text) = ui.question(cx).expect("a question");
    assert_eq!(
        text,
        "Its text is in no file and will be lost if you don’t save it. What is still running in \
         it will be cancelled."
    );
    ui.answer("Don’t Save", cx);
    wait_until_cancelled(&setup, &ui, "wait a", cx);
    ui.wait_until("the session to close", cx, |_| {
        setup.driver.sessions.load(Ordering::SeqCst) == 0
    });
    assert!(!ui.has("query-status", cx), "nothing reaches the new tab");
}

#[gpui_kit::test]
fn deleting_the_connection_stops_its_queries(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup(cx);
    setup.driver.state().held.insert("wait a".into());
    run(&ui, "wait a", cx);
    wait_until_asked(&setup, &ui, "wait a", cx);

    ui.choose(&saved, "Delete…", cx);
    ui.answer("Delete", cx);
    wait_until_cancelled(&setup, &ui, "wait a", cx);
    wait_for_status(&ui, "Cancelled · ", cx);
    assert_eq!(
        ui.label("choose-connection", cx).as_deref(),
        Some("Connection: Choose connection")
    );
    assert!(!ui.has("choose-database", cx));
}

#[gpui_kit::test]
fn a_failed_connection_ends_the_run(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.click("start-query", cx);
    ui.fill_form("unreachable", cx);
    ui.click("save-connection", cx);
    ui.pick("choose-connection", "unreachable", cx);
    wait_for_label(&ui, "query-notice", "Couldn’t reach the server", cx);

    run(&ui, "rows 1", cx);
    wait_for_status(&ui, "Failed · ", cx);
    assert_eq!(messages(&ui, cx), ["Error: No route to host."]);
}

fn cell_center(ui: &Ui, label: &str, cx: &mut TestAppContext) -> gpui_kit::Point<gpui_kit::Pixels> {
    ui.with(cx, |window, _| {
        let cells = window.find_all_by_role(Role::GridCell);
        let cell = cells.iter().find(|cell| cell.label() == Some(label));
        cell.expect(label).bounds().center()
    })
}

fn right_click(ui: &Ui, cell: &str, cx: &mut TestAppContext) {
    let center = cell_center(ui, cell, cx);
    ui.with(cx, |window, cx| {
        window.pointer_down(center, gpui_kit::MouseButton::Right, cx);
        window.pointer_up(center, gpui_kit::MouseButton::Right, cx);
    });
}

fn choose_item(ui: &Ui, item: &str, cx: &mut TestAppContext) {
    ui.with(cx, |window, cx| {
        let items = window.find_all_by_role(Role::MenuItem);
        let found = items.iter().find(|found| found.label() == Some(item));
        let center = found.expect(item).bounds().center();
        click_at(center, window, cx);
    });
}

/// Waits for the clipboard, which is filled in the background.
fn assert_copied(ui: &Ui, expected: &str, cx: &mut TestAppContext) {
    let started = std::time::Instant::now();
    loop {
        ui.with(cx, |_, _| {});
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        if copied.as_deref() == Some(expected) {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("old".into()));
            return;
        }
        assert!(
            started.elapsed().as_secs() < 20,
            "{copied:?} instead of {expected:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn cells_and_rows_can_be_copied(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    let long = "x".repeat(1_000);
    let script = format!("columns id,name\nrow 1,{long}\nrow 2,NULL\nrow 3,c");
    run(&ui, "print x", cx);
    ui.with(cx, |window, cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(script));
        let editor = window.find_all_by_role(Role::MultilineTextInput);
        let center = editor.first().expect("an editor").bounds().center();
        click_at(center, window, cx);
        window.press("secondary-a", cx);
        window.press("secondary-v", cx);
    });
    ui.click("run-query", cx);
    wait_for_status(&ui, "Completed · 3 rows · ", cx);

    // Everything, although the cell shows only the start.
    let shown = format!("{}…", "x".repeat(300));
    let center = cell_center(&ui, &shown, cx);
    ui.with(cx, |window, cx| click_at(center, window, cx));
    ui.with(cx, |window, cx| window.press("secondary-c", cx));
    assert_copied(&ui, &long, cx);

    right_click(&ui, "3", cx);
    choose_item(&ui, "Copy", cx);
    assert_copied(&ui, "3", cx);
    // The table has the focus again.
    ui.with(cx, |window, cx| window.press("secondary-shift-c", cx));
    assert_copied(&ui, "id\n3", cx);

    // The strip at the start of a row selects all of it.
    ui.with(cx, |window, cx| {
        let row = window.find_all_by_role(Role::Row);
        let row = row.get(1).expect("a second row").bounds();
        let strip = gpui_kit::point(row.left() + px(5.), row.center().y);
        click_at(strip, window, cx);
    });
    ui.with(cx, |window, cx| window.press("shift-down", cx));
    ui.with(cx, |window, cx| window.press("secondary-c", cx));
    assert_copied(&ui, "2\t\n3\tc", cx);
    // A right click inside of the selection keeps it.
    right_click(&ui, "c", cx);
    choose_item(&ui, "Copy with Column Names", cx);
    assert_copied(&ui, "id\tname\n2\t\n3\tc", cx);
}

fn click_cell(ui: &Ui, cell: &str, shift: bool, cx: &mut TestAppContext) {
    let center = cell_center(ui, cell, cx);
    match shift {
        true => ui.shift_click_at(center, cx),
        false => ui.with(cx, |window, cx| click_at(center, window, cx)),
    }
}

fn copy(ui: &Ui, cx: &mut TestAppContext) {
    ui.with(cx, |window, cx| window.press("secondary-c", cx));
}

#[gpui_kit::test]
fn a_click_with_shift_selects_the_rows_between(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    let script = "columns id,name\nrow 1,a\nrow 2,b\nrow 3,{\"x\": 1}\nrow 4,d\nrow 5,NULL";
    run(&ui, script, cx);
    wait_for_status(&ui, "Completed · 5 rows · ", cx);

    // From any cell to any other.
    click_cell(&ui, "b", false, cx);
    click_cell(&ui, "4", true, cx);
    copy(&ui, cx);
    let json = "\"{\"\"x\"\": 1}\"";
    assert_copied(&ui, &format!("2\tb\n3\t{json}\n4\td"), cx);
    // Another one starts at the same row, also upwards.
    click_cell(&ui, "1", true, cx);
    copy(&ui, cx);
    assert_copied(&ui, "1\ta\n2\tb", cx);
    // The keyboard goes on from there.
    ui.with(cx, |window, cx| window.press("shift-down", cx));
    copy(&ui, cx);
    assert_copied(&ui, "2\tb", cx);

    // On JSON it does not open a tab.
    let titles = ui.with(cx, |window, _| window.find_all_by_role(Role::Tab).len());
    click_cell(&ui, "a", false, cx);
    let link = ui.with(cx, |window, _| {
        window.find(("open-json", 1usize)).bounds().center()
    });
    ui.shift_click_at(link, cx);
    copy(&ui, cx);
    assert_copied(&ui, &format!("1\ta\n2\tb\n3\t{json}"), cx);
    let now = ui.with(cx, |window, _| window.find_all_by_role(Role::Tab).len());
    assert_eq!(now, titles);

    // A click without Shift is about one cell again.
    click_cell(&ui, "d", false, cx);
    copy(&ui, cx);
    assert_copied(&ui, "d", cx);

    // From a cell to the number of a row, and to the strip before it.
    let number = |row: usize| ("row-number", row);
    let center = ui.with(cx, |window, _| window.find(number(4)).bounds().center());
    ui.shift_click_at(center, cx);
    copy(&ui, cx);
    assert_copied(&ui, "4\td\n5\t", cx);
    click_cell(&ui, "d", false, cx);
    let strip = ui.with(cx, |window, _| {
        let row = window.find_all_by_role(Role::Row);
        let row = row.get(1).expect("a second row").bounds();
        gpui_kit::point(row.left() + px(5.), row.center().y)
    });
    ui.shift_click_at(strip, cx);
    copy(&ui, cx);
    assert_copied(&ui, &format!("2\tb\n3\t{json}\n4\td"), cx);
    // From the number of a row to a cell.
    ui.click(number(0), cx);
    click_cell(&ui, "2", true, cx);
    ui.with(cx, |window, cx| window.press("secondary-shift-c", cx));
    assert_copied(&ui, "id\tname\n1\ta\n2\tb", cx);
}

/// Answers the save dialog once it is there.
fn choose_path(ui: &Ui, path: Option<std::path::PathBuf>, cx: &mut TestAppContext) {
    let started = std::time::Instant::now();
    while !cx.did_prompt_for_new_path() {
        assert!(started.elapsed().as_secs() < 20, "no save dialog");
        ui.with(cx, |_, _| {});
    }
    cx.simulate_new_path_selection(|_| path);
}

#[gpui_kit::test]
fn a_result_can_be_exported(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    run(&ui, "columns a\nrow 1\ncolumns ad,b\nrow ş,NULL", cx);
    wait_for_status(&ui, "Completed · 2 rows in 2 results · ", cx);
    show(&ui, "Result 2", cx);

    let path = setup.folder.path().join("a.csv");
    ui.pick("export-result", "CSV…", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 1 row to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    let bytes = std::fs::read_to_string(&path).unwrap();
    assert_eq!(bytes, "\u{feff}ad,b\r\nş,\r\n");

    // It says why it failed, and a new query does not hide that.
    let missing = setup.folder.path().join("missing").join("a.xlsx");
    ui.pick("export-result", "Excel…", cx);
    choose_path(&ui, Some(missing.clone()), cx);
    let start = format!("Couldn’t write {}: ", missing.display());
    ui.wait_until("the failure", cx, |window| {
        let notice = window.try_find("export-notice");
        notice.is_some_and(|notice| notice.label().unwrap_or_default().starts_with(&start))
    });
    run(&ui, "columns a", cx);
    wait_for_status(&ui, "Completed · 0 rows · ", cx);
    assert!(ui.has("export-notice", cx));

    // Closing the dialog does nothing.
    ui.pick("export-result", "Excel…", cx);
    choose_path(&ui, None, cx);
    ui.with(cx, |_, _| {});
    assert!(!ui.has("export-notice", cx));
}

#[gpui_kit::test]
fn exporting_part_of_a_result_asks_first(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    run(&ui, "columns a\nrow 1\nbroken", cx);
    wait_for_status(&ui, "Failed · 1 row · ", cx);
    show(&ui, "Results", cx);
    ui.pick("export-result", "CSV…", cx);
    ui.answer("Cancel", cx);
    assert!(!cx.did_prompt_for_new_path());

    ui.pick("export-result", "CSV…", cx);
    ui.answer("Export", cx);
    choose_path(&ui, None, cx);
}

/// The first column of a file, without its name.
fn exported(path: &std::path::Path) -> Vec<i64> {
    let text = std::fs::read_to_string(path).unwrap();
    text.lines()
        .skip(1)
        .map(|row| row.parse().unwrap())
        .collect()
}

fn asked(setup: &Setup, query: &str) -> usize {
    let asked = &setup.driver.state().asked;
    asked
        .iter()
        .filter(|name| *name == &format!("query {query}"))
        .count()
}

#[gpui_kit::test]
fn an_export_has_the_rows_past_the_limit(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    let query = "columns other\nrow 7\ncolumns a\nrows 5000\nuse tempdb";
    run(&ui, query, cx);
    wait_for_status(&ui, "Completed · 1,000 rows in 2 results · ", cx);
    // The query is not taken from the editor.
    write(&ui, "print other", cx);
    show(&ui, "Result 2", cx);

    let path = setup.folder.path().join("a.csv");
    ui.pick("export-result", "CSV…", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 5,000 rows to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    assert!(exported(&path).into_iter().eq(0..5_000));
    assert_eq!(asked(&setup, query), 2);
    // It ran where it ran first. The query itself goes back to the other.
    let uses = setup.driver.state().asked.clone();
    let uses: Vec<_> = uses
        .iter()
        .filter(|name| name.starts_with("use "))
        .collect();
    assert_eq!(uses, ["use master"]);
    // The table still has what it had.
    wait_for_status(&ui, "Completed · 1,000 rows in 2 results · ", cx);

    // A result that is loaded completely needs no server.
    show(&ui, "Result 1", cx);
    ui.pick("export-result", "CSV…", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 1 row to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    assert_eq!(asked(&setup, query), 2);
}

#[gpui_kit::test]
fn a_query_that_may_change_data_runs_again_only_if_told_to(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    run(&ui, "change\ncolumns a\nrows 1500", cx);
    wait_for_status(&ui, "Completed · 1,000 rows · ", cx);
    let changes = || setup.driver.state().changes;
    let path = setup.folder.path().join("a.csv");

    ui.pick("export-result", "CSV…", cx);
    ui.answer("Cancel", cx);
    assert!(!cx.did_prompt_for_new_path());

    ui.pick("export-result", "CSV…", cx);
    ui.answer("Export 1,000 rows", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 1,000 rows to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    assert_eq!(changes(), 1);

    ui.pick("export-result", "CSV…", cx);
    ui.answer("Run Again", cx);
    assert_eq!(changes(), 1);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 1,500 rows to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    assert_eq!(changes(), 2);
    assert_eq!(exported(&path).len(), 1_500);
}

#[gpui_kit::test]
fn an_export_can_be_cancelled(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    let query = "columns a\nrows 1500\nwait";
    run(&ui, query, cx);
    wait_for_status(&ui, "Completed · 1,000 rows · ", cx);
    let path = setup.folder.path().join("a.csv");
    std::fs::write(&path, "old").unwrap();
    let files = || std::fs::read_dir(setup.folder.path()).unwrap().count();
    let before = files();

    setup.driver.state().held.insert("wait".into());
    ui.pick("export-result", "CSV…", cx);
    choose_path(&ui, Some(path.clone()), cx);
    wait_for_label(
        &ui,
        "export-progress",
        "Exporting all rows · 1,500 so far",
        cx,
    );
    // Nothing else can use the session.
    run(&ui, "print other", cx);
    assert_eq!(asked(&setup, "print other"), 0);

    ui.click("cancel-query", cx);
    ui.wait_until("the end of the export", cx, |window| {
        window.try_find("export-progress").is_none()
    });
    // The server was told, and nothing is left on the disk.
    assert_eq!(setup.driver.state().cancelled, ["wait"]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    assert_eq!(files(), before);
    assert!(!ui.has("export-notice", cx));

    // The session goes on.
    run(&ui, "print other", cx);
    wait_for_status(&ui, "Completed · ", cx);
}

#[gpui_kit::test]
fn an_export_that_fails_says_why(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    let path = setup.folder.path().join("a.csv");
    let export = |ui: &Ui, cx: &mut TestAppContext| {
        ui.pick("export-result", "CSV…", cx);
    };

    // The query has other columns now.
    run(&ui, "changes\nrows 1500", cx);
    wait_for_status(&ui, "Completed · 1,000 rows · ", cx);
    setup.driver.state().changes += 1;
    export(&ui, cx);
    ui.answer("Run Again", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = "The query returned other columns when it ran again.";
    wait_for_label(&ui, "export-notice", label, cx);

    // The server reports an error.
    let query = "columns a\nrows 1500\nwait";
    run(&ui, query, cx);
    wait_for_status(&ui, "Completed · 1,000 rows · ", cx);
    setup
        .driver
        .state()
        .failing
        .insert("wait".into(), "Too bad.".into());
    export(&ui, cx);
    choose_path(&ui, Some(path.clone()), cx);
    wait_for_label(&ui, "export-notice", "Error: Too bad.", cx);
    assert!(!path.exists());

    // The session is lost, so its temporary tables are gone.
    setup.driver.state().failing.clear();
    setup.driver.state().held.insert("wait".into());
    export(&ui, cx);
    choose_path(&ui, Some(path.clone()), cx);
    wait_for_label(
        &ui,
        "export-progress",
        "Exporting all rows · 1,500 so far",
        cx,
    );
    setup.driver.state().cut = true;
    wait_for_label(
        &ui,
        "export-notice",
        "The connection to the server was lost.",
        cx,
    );
    wait_for_label(&ui, "query-notice", "Session reset", cx);
    let times = asked(&setup, query);
    export(&ui, cx);
    ui.answer("Export", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 1,000 rows to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    assert_eq!(asked(&setup, query), times);
}

#[gpui_kit::test]
fn messages_count_lines_as_the_editor_does(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    write(&ui, "print first\nerror second", cx);
    ui.with(cx, |window, cx| window.press("shift-home", cx));
    ui.click("run-query", cx);
    wait_for_status(&ui, "Completed · ", cx);
    show(&ui, "Messages", cx);
    assert_eq!(messages(&ui, cx), ["Error, line 2: second"]);
}

/// The whole way to a real server.
#[gpui_kit::test]
fn runs_and_cancels_queries_on_sql_server(cx: &mut TestAppContext) {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let Some(server) = tokio.block_on(container::server()) else {
        return;
    };
    let setup = Setup::new();
    let ui = Ui::open(setup.connections_with(vec![Arc::new(SqlServer)], cx), cx);
    ui.click("start-query", cx);
    ui.fill_form(&server.host, cx);
    ui.fill("connection-port", &server.port.to_string(), cx);
    ui.fill("connection-user", &server.user, cx);
    ui.fill("connection-password", server.password.expose_secret(), cx);
    ui.click("connection-trust", cx);
    ui.fill("connection-name", "server", cx);
    ui.click("save-connection", cx);
    ui.pick("choose-connection", "server", cx);
    wait_for_label(&ui, "choose-database", "Database: master", cx);

    run(
        &ui,
        "CREATE TABLE #kept (id int); BEGIN TRANSACTION; INSERT #kept VALUES (7);
         PRINT 'ready'; SELECT id, NULL AS nothing FROM #kept",
        cx,
    );
    wait_for_status(&ui, "Completed · 1 row · ", cx);
    assert_eq!(cells(&ui, cx), ["7", "NULL"]);

    run(&ui, "WAITFOR DELAY '00:01:00'", cx);
    wait_for_status(&ui, "Running · 1 s", cx);
    ui.click("cancel-query", cx);
    wait_for_status(&ui, "Cancelled · ", cx);
    assert!(!ui.has("query-notice", cx), "the session is kept");

    // Neither the table nor the transaction is lost.
    run(&ui, "USE tempdb; SELECT id, @@TRANCOUNT FROM #kept", cx);
    wait_for_status(&ui, "Completed · 1 row · ", cx);
    assert_eq!(cells(&ui, cx), ["7", "1"]);
    wait_for_label(&ui, "choose-database", "Database: tempdb", cx);

    run(&ui, "SELECT 1;\nSELECT * FROM missing", cx);
    wait_for_status(&ui, "Failed · ", cx);
    let shown = messages(&ui, cx);
    assert_eq!(
        shown.last().map(String::as_str),
        Some("Error 208, line 2: Invalid object name 'missing'.")
    );

    let script = "INSERT #kept VALUES (8), (9)\nGO\nSELECT * FROM missing\nGO\nPRINT 'end'";
    run(&ui, script, cx);
    wait_for_status(&ui, "Failed · ", cx);
    assert_eq!(
        messages(&ui, cx),
        [
            "2 rows inserted",
            "Error 208, line 3: Invalid object name 'missing'.",
            "end",
            "Error: 1 of 3 batches failed."
        ]
    );

    // Every row goes to the file, with the temporary table of the session.
    let numbers = "SELECT kept.id + value * 10 AS id, N'Şule' AS ad FROM #kept AS kept
        CROSS JOIN GENERATE_SERIES(1, 20000) WHERE id = 7 ORDER BY id";
    run(&ui, numbers, cx);
    wait_for_status(&ui, "Completed · 1,000 rows · ", cx);
    let expected = (1..=20_000).map(|number| number * 10 + 7);
    let path = setup.folder.path().join("a.csv");
    ui.pick("export-result", "CSV…", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 20,000 rows to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    let text = std::fs::read_to_string(&path).unwrap();
    let rows = expected.clone().map(|id| format!("{id},Şule"));
    assert!(text.lines().skip(1).eq(rows));

    let path = setup.folder.path().join("a.xlsx");
    ui.pick("export-result", "Excel…", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 20,000 rows to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    let mut book: calamine::Xlsx<_> = calamine::open_workbook(&path).unwrap();
    let sheet = calamine::Reader::worksheet_range(&mut book, "Sheet1").unwrap();
    let ids = sheet.rows().skip(1).map(|row| row[0].to_string());
    assert!(ids.eq(expected.map(|id| id.to_string())));

    // A change is not repeated without asking, and a cancelled export stops on
    // the server.
    let slow = "INSERT #kept VALUES (1); SELECT value FROM GENERATE_SERIES(1, 5000);
        WAITFOR DELAY '00:01:00'";
    run(&ui, slow, cx);
    ui.wait_until("the row limit", cx, |window| {
        let status = window.try_find("result-limit");
        let label = status.and_then(|status| status.label().map(str::to_owned));
        label.is_some_and(|label| label.contains("still running"))
    });
    ui.click("cancel-query", cx);
    wait_for_status(&ui, "Cancelled · ", cx);
    let path = setup.folder.path().join("b.csv");
    ui.pick("export-result", "CSV…", cx);
    ui.answer("Run Again", cx);
    choose_path(&ui, Some(path.clone()), cx);
    // The server keeps the last few back while it waits.
    ui.wait_until("rows", cx, |window| {
        let progress = window.try_find("export-progress");
        let label = progress.and_then(|progress| progress.label().map(str::to_owned));
        label.is_some_and(|label| label.contains("· 4,"))
    });
    ui.click("cancel-query", cx);
    ui.wait_until("the end of the export", cx, |window| {
        window.try_find("export-progress").is_none()
    });
    assert!(!path.exists());
    run(
        &ui,
        "SELECT @@TRANCOUNT, COUNT(*) FROM #kept WHERE id = 1",
        cx,
    );
    wait_for_status(&ui, "Completed · 1 row · ", cx);
    // The session is kept, and the change was made twice, as agreed.
    assert_eq!(cells(&ui, cx), ["1", "2"]);
}

#[gpui_kit::test]
fn a_run_can_be_cancelled_while_it_connects(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.click("start-query", cx);
    ui.fill_form("silent", cx);
    ui.click("save-connection", cx);
    ui.pick("choose-connection", "silent", cx);
    run(&ui, "rows 1", cx);
    wait_for_status(&ui, "Connecting", cx);
    let waiting = |count| {
        let waiting = Arc::clone(&setup.driver.waiting);
        move |_: &mut Window| waiting.load(Ordering::SeqCst) == count
    };
    ui.wait_until("the attempt", cx, waiting(1));

    ui.click("cancel-query", cx);
    wait_for_status(&ui, "Cancelled · ", cx);
    ui.wait_until("the attempt to stop", cx, waiting(0));
}

#[gpui_kit::test]
fn only_visible_columns_are_drawn(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    run(&ui, "wide 1000", cx);

    wait_for_status(&ui, "Completed · 1 row · ", cx);
    let drawn = cells(&ui, cx).len();
    assert!((1..100).contains(&drawn), "{drawn} columns are drawn");
}

/// Every way of closing the active tab.
fn close_tab(ui: &Ui, way: usize, number: usize, cx: &mut TestAppContext) {
    match way {
        0 => ui.click(("close-query", number), cx),
        1 => ui.with(cx, |window, cx| window.press("secondary-w", cx)),
        _ => ui.command(CloseQuery, cx),
    }
}

fn has_tab(ui: &Ui, number: usize, cx: &mut TestAppContext) -> bool {
    ui.with(cx, |window, _| {
        window.try_find(("close-query", number)).is_some()
    })
}

#[gpui_kit::test]
fn closing_a_tab_with_text_asks_first(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    let mut number = 1;
    for way in 0..3 {
        write(&ui, "SELECT 1", cx);
        close_tab(&ui, way, number, cx);
        let (title, text) = ui.question(cx).expect("a question");
        assert_eq!(title, "Save “Query 1” before closing?");
        assert_eq!(
            text,
            "Its text is in no file and will be lost if you don’t save it."
        );
        // The same shortcut again does not add a second question.
        ui.with(cx, |window, cx| window.press("secondary-w", cx));
        assert!(ui.question(cx).is_some());

        ui.escape(cx);
        assert_eq!(ui.question(cx), None);
        assert!(has_tab(&ui, number, cx), "Escape keeps it");
        close_tab(&ui, way, number, cx);
        ui.answer("Cancel", cx);
        assert!(has_tab(&ui, number, cx), "Cancel keeps it");

        close_tab(&ui, way, number, cx);
        ui.answer("Don’t Save", cx);
        assert!(!has_tab(&ui, number, cx));
        ui.click("start-query", cx);
        number += 1;

        for blank in ["", " \n\t "] {
            write(&ui, blank, cx);
            close_tab(&ui, way, number, cx);
            assert_eq!(ui.question(cx), None);
            assert!(!has_tab(&ui, number, cx));
            ui.click("start-query", cx);
            number += 1;
        }
    }
}

/// Saves another server for a connection.
fn move_connection(ui: &Ui, saved: &SavedConnection, host: &str, cx: &mut TestAppContext) {
    ui.choose(saved, "Edit…", cx);
    ui.fill("connection-host", host, cx);
    ui.fill("connection-name", host, cx);
    ui.click("save-connection", cx);
    assert!(!ui.form_is_open(cx));
}

#[gpui_kit::test]
fn a_tab_stays_on_the_old_server_until_it_reconnects(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup(cx);
    move_connection(&ui, &saved, "other", cx);

    let shown = |ui: &Ui, cx: &mut TestAppContext| ui.label("choose-connection", cx).unwrap();
    assert_eq!(shown(&ui, cx), "Connection: server");
    assert!(ui.has("connection-changed", cx));
    run(&ui, "print a", cx);
    wait_for_status(&ui, "Completed · ", cx);
    assert_eq!(setup.driver.state().host.as_deref(), Some("server"));
    assert_eq!(setup.driver.sessions.load(Ordering::SeqCst), 1);

    // A new tab has no session to keep.
    ui.click("new-query", cx);
    assert_eq!(shown(&ui, cx), "Connection: other");
    assert!(!ui.has("connection-changed", cx));
    close_tab(&ui, 0, 2, cx);

    ui.click("reconnect", cx);
    ui.wait_until("the new session", cx, |_| {
        setup.driver.state().host.as_deref() == Some("other")
    });
    assert_eq!(shown(&ui, cx), "Connection: other");
    assert!(!ui.has("connection-changed", cx));
}

#[gpui_kit::test]
fn a_lost_session_does_not_move_to_the_new_server_by_itself(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup(cx);
    move_connection(&ui, &saved, "other", cx);
    run(&ui, "lose", cx);
    wait_for_label(&ui, "query-notice", "Session reset", cx);
    assert_eq!(
        ui.label("choose-connection", cx).as_deref(),
        Some("Connection: other")
    );
    assert_eq!(setup.driver.state().host.as_deref(), Some("server"));

    run(&ui, "print a", cx);
    wait_for_status(&ui, "Completed · ", cx);
    assert_eq!(setup.driver.state().host.as_deref(), Some("other"));
}

#[gpui_kit::test]
fn a_new_name_is_shown_without_reconnecting(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup(cx);
    ui.choose(&saved, "Edit…", cx);
    ui.fill("connection-name", "Sales", cx);
    ui.click("save-connection", cx);
    assert_eq!(
        ui.label("choose-connection", cx).as_deref(),
        Some("Connection: Sales")
    );
    assert!(!ui.has("connection-changed", cx));
    assert_eq!(setup.driver.sessions.load(Ordering::SeqCst), 1);
}

/// A tab on `shop`, on a server like Azure SQL Database.
fn setup_separate(cx: &mut TestAppContext) -> (Setup, Ui) {
    let setup = Setup::new();
    setup.driver.state().separate = true;
    for name in ["archive", "master", "shop"] {
        let databases = &mut setup.driver.state().databases;
        databases.insert(name.into(), Default::default());
    }
    let ui = setup.open(cx);
    ui.click("start-query", cx);
    ui.fill_form("server", cx);
    ui.fill("connection-database", "shop", cx);
    ui.click("save-connection", cx);
    ui.pick("choose-connection", "server", cx);
    wait_for_databases(&setup, &ui, cx);
    (setup, ui)
}

fn refuse(setup: &Setup, database: &str) {
    let mut state = setup.driver.state();
    let request = format!("connect {database}");
    state.failing.insert(request, "Login failed.".into());
}

/// The list is there, and the connection it came from is closed.
fn wait_for_databases(setup: &Setup, ui: &Ui, cx: &mut TestAppContext) {
    ui.wait_until("the databases", cx, |_| {
        let listed = setup.driver.state().asked.contains(&"databases".into());
        listed && setup.driver.sessions.load(Ordering::SeqCst) == 1
    });
}

#[gpui_kit::test]
fn on_azure_another_database_needs_another_session(cx: &mut TestAppContext) {
    let (setup, ui) = setup_separate(cx);
    wait_for_label(&ui, "choose-database", "Database: shop", cx);

    // Nothing ran, so nothing is lost.
    ui.pick("choose-database", "archive", cx);
    wait_for_label(&ui, "choose-database", "Database: archive", cx);
    run(&ui, "columns a\nrow 1", cx);
    wait_for_status(&ui, "Completed · 1 row · ", cx);
    assert!(!ui.has("query-notice", cx));

    ui.pick("choose-database", "shop", cx);
    wait_for_label(&ui, "query-notice", "Session reset", cx);
    run(&ui, "columns a\nrow 1", cx);
    wait_for_status(&ui, "Completed · 1 row · ", cx);
    let asked = setup.driver.state().asked.clone();
    let connects = asked.iter().filter(|name| name.starts_with("connect"));
    assert_eq!(
        connects.collect::<Vec<_>>(),
        [
            "connect shop",
            "connect master",
            "connect archive",
            "connect shop"
        ]
    );
    assert!(!asked.iter().any(|name| name.starts_with("use")));
    ui.wait_until("the old sessions to close", cx, |_| {
        setup.driver.sessions.load(Ordering::SeqCst) == 1
    });
}

#[gpui_kit::test]
fn on_azure_a_refused_database_is_an_error_and_another_works(cx: &mut TestAppContext) {
    let (setup, ui) = setup_separate(cx);
    run(&ui, "print x", cx);
    wait_for_status(&ui, "Completed", cx);
    refuse(&setup, "archive");

    ui.pick("choose-database", "archive", cx);
    wait_for_label(&ui, "query-notice", "Sign-in failed", cx);

    ui.pick("choose-database", "shop", cx);
    run(&ui, "columns a\nrow 1", cx);
    wait_for_status(&ui, "Completed · 1 row · ", cx);
    assert!(!ui.has("query-notice", cx));
}

#[gpui_kit::test]
fn on_azure_a_user_of_one_database_can_run_queries(cx: &mut TestAppContext) {
    let setup = Setup::new();
    refuse(&setup, "master");
    {
        let mut state = setup.driver.state();
        state.separate = true;
        state.databases.insert("shop".into(), Default::default());
    }
    let ui = setup.open(cx);
    ui.click("start-query", cx);
    ui.fill_form("server", cx);
    ui.fill("connection-database", "shop", cx);
    ui.click("save-connection", cx);
    ui.pick("choose-connection", "server", cx);
    wait_for_databases(&setup, &ui, cx);

    run(&ui, "columns a\nrow 1", cx);
    wait_for_status(&ui, "Completed · 1 row · ", cx);
    assert!(!ui.has("query-notice", cx));
}

#[gpui_kit::test]
fn the_status_bar_follows_the_active_tab(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    let place = |cx: &mut TestAppContext| ui.label("connection-status", cx).unwrap();
    assert_eq!(place(cx), "Not connected");
    ui.quit(cx);

    let (_setup, ui, _) = self::setup(cx);
    let place = |cx: &mut TestAppContext| ui.label("connection-status", cx).unwrap();
    assert_eq!(place(cx), "server, master");
    run(&ui, "columns a\nrow 1", cx);
    wait_for_status(&ui, "Completed · 1 row · ", cx);

    ui.click("new-query", cx);
    assert_eq!(place(cx), "server, master, not connected");
    assert!(!ui.has("query-status", cx), "nothing ran in this one");

    // The first one is still connected.
    ui.click(("close-query", 2usize), cx);
    assert_eq!(place(cx), "server, master");
    wait_for_status(&ui, "Completed · 1 row · ", cx);

    ui.click(("close-query", 1usize), cx);
    ui.answer("Don’t Save", cx);
    assert!(ui.has("start", cx) && !ui.has("query-status", cx));
    ui.wait_until("the session to close", cx, |window| {
        let status = window.find("connection-status");
        status.label() == Some("Not connected")
    });

    // The next one uses the same connection.
    ui.with(cx, |window, cx| window.press("secondary-t", cx));
    let connection = ui.label("choose-connection", cx);
    assert_eq!(connection.as_deref(), Some("Connection: server"));
}

#[gpui_kit::test]
fn a_new_tab_does_not_use_a_deleted_connection(cx: &mut TestAppContext) {
    let (_setup, ui, saved) = setup(cx);
    ui.click(("close-query", 1usize), cx);
    ui.choose(&saved, "Delete…", cx);
    ui.answer("Delete", cx);

    ui.click("start-query", cx);
    let connection = ui.label("choose-connection", cx);
    assert_eq!(connection.as_deref(), Some("Connection: Choose connection"));
    assert!(!ui.has("query-notice", cx));
}

#[gpui_kit::test]
fn the_sidebar_and_the_results_can_be_hidden(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    ui.click("toggle-sidebar", cx);
    assert!(!ui.has("add-connection", cx));
    ui.click("toggle-sidebar", cx);
    assert!(ui.has("add-connection", cx));

    let has_results =
        |cx: &mut TestAppContext| labels(&ui, Role::Tab, cx).contains(&"Messages".to_owned());
    assert!(has_results(cx));
    ui.click("toggle-results", cx);
    assert!(!has_results(cx));
    // What a run says could be an error, so it is shown.
    run(&ui, "print a", cx);
    wait_for_status(&ui, "Completed · ", cx);
    assert!(has_results(cx));

    // Shortcuts still work if the results had the focus.
    run(&ui, "columns a\nrow 1", cx);
    wait_for_status(&ui, "Completed · 1 row", cx);
    let cell = cell_center(&ui, "1", cx);
    ui.with(cx, |window, cx| click_at(cell, window, cx));
    ui.click("toggle-results", cx);
    ui.with(cx, |window, cx| window.press("secondary-t", cx));
    assert!(has_tab(&ui, 2, cx));
}

#[gpui_kit::test]
fn a_row_number_selects_its_row(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    run(&ui, "columns id\nrow 7\nrow 8\nrow 9", cx);
    wait_for_status(&ui, "Completed · 3 rows · ", cx);
    let click = |row: usize, keys: gpui_kit::Modifiers, cx: &mut TestAppContext| {
        ui.with(cx, |window, cx| {
            window.click_with_modifiers(("row-number", row), keys, cx);
            window.press("secondary-c", cx);
        });
    };
    click(1, gpui_kit::Modifiers::default(), cx);
    assert_copied(&ui, "8", cx);
    click(2, gpui_kit::Modifiers::shift(), cx);
    assert_copied(&ui, "8\n9", cx);
    let secondary = cx.update(|cx| gpui_kit::Modifiers::secondary_key(cx));
    click(1, secondary, cx);
    assert_copied(&ui, "9", cx);
}

/// No tab is a state that is kept too.
#[gpui_kit::test]
fn the_start_screen_comes_back(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    ui.click(("close-query", 1usize), cx);
    ui.quit(cx);
    let ui = setup.open(cx);
    assert!(ui.has("start", cx));
}
