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
    connections::SavedConnection,
    testing::{Setup, Ui, click_at, container},
};

/// Titles of the open tabs, with the active one in brackets.
fn tabs(pane: &Entity<QueryPane>, cx: &App) -> Vec<String> {
    let pane = pane.read(cx);
    pane.tabs
        .iter()
        .enumerate()
        .map(|(index, tab)| match index == pane.active {
            true => format!("[{}]", tab.view.read(cx).title()),
            false => tab.view.read(cx).title().to_string(),
        })
        .collect()
}

fn open_pane(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<QueryPane>) {
    cx.update(gpui_kit::init);
    let connections = Setup::new().connections(cx);
    let mut pane = None;
    let window = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let view = cx.new(|cx| QueryPane::new(connections, window, cx));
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
fn closing_the_last_tab_opens_an_empty_one(cx: &mut TestAppContext) {
    let (window, pane) = open_pane(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("SELECT 1", cx);
        assert_eq!(pane.read(cx).tabs[0].view.read(cx).text(cx), "SELECT 1");

        window.click(("close-query", 1usize), cx);
        assert_eq!(tabs(&pane, cx), ["[Query 2]"]);
        assert_eq!(pane.read(cx).tabs[0].view.read(cx).text(cx), "");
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
            .map(|tab| tab.view.read(cx).text(cx).to_string())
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
    assert_eq!(labels(&ui, Role::ColumnHeader, cx), ["id", "name"]);
    assert_eq!(cells(&ui, cx), ["1", "NULL", "2", ""]);

    show(&ui, "Messages", cx);
    assert_eq!(messages(&ui, cx), ["hello"]);
}

#[gpui_kit::test]
fn without_a_connection_or_a_text_nothing_runs(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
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
    assert_eq!(labels(&ui, Role::ColumnHeader, cx), ["b"]);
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

    let status = wait_for_status(&ui, "Completed · 1,000 rows · ", cx);
    assert!(
        status.ends_with("Only the first 1,000 rows are shown."),
        "{status}"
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
    let label = format!("Exported to {}", path.display());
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
    let (setup, ui, _) = setup(cx);
    run(&ui, "columns a\nrows 5000", cx);
    wait_for_status(&ui, "Completed · 1,000 rows · ", cx);

    ui.pick("export-result", "Excel…", cx);
    ui.answer("Cancel", cx);
    assert!(!cx.did_prompt_for_new_path());

    let path = setup.folder.path().join("a.xlsx");
    ui.pick("export-result", "Excel…", cx);
    ui.answer("Export", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);

    // So does a query that did not finish.
    run(&ui, "columns a\nrow 1\nbroken", cx);
    wait_for_status(&ui, "Failed · 1 row · ", cx);
    show(&ui, "Results", cx);
    ui.pick("export-result", "CSV…", cx);
    ui.answer("Export", cx);
    choose_path(&ui, None, cx);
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
    let ui = Ui::open(setup.connections_with(Arc::new(SqlServer), cx), cx);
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
}

#[gpui_kit::test]
fn a_run_can_be_cancelled_while_it_connects(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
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
