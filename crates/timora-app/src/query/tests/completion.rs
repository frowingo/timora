//! The names that the editor offers.

use super::{tabs::text, *};

fn setup_names(cx: &mut TestAppContext) -> (Setup, Ui) {
    let (setup, ui, _) = setup(cx);
    let mut state = setup.driver.state();
    state.many_folders = true;
    let names = |names: &[&str]| names.iter().map(|name| ((*name).to_owned(), 1)).collect();
    let schemas = [
        (
            "dbo".to_owned(),
            names(&["orders", "order lines", "customers"]),
        ),
        ("sales".to_owned(), names(&["reorders"])),
    ];
    state
        .databases
        .insert("master".into(), schemas.into_iter().collect());
    let columns = [
        ("orders", vec![("id", "int"), ("note", "text")]),
        ("customers", vec![("id", "int"), ("name", "text")]),
    ];
    for (table, columns) in columns {
        let list = format!("master dbo.{table} Columns");
        state.objects.insert(list, columns);
    }
    drop(state);
    (setup, ui)
}

/// Types as a person does, one letter after another.
fn type_text(ui: &Ui, text: &str, cx: &mut TestAppContext) {
    for letter in text.chars() {
        ui.with(cx, |window, cx| window.input(&letter.to_string(), cx));
    }
}

fn offered(ui: &Ui, cx: &mut TestAppContext) -> Vec<String> {
    cx.run_until_parked();
    labels(ui, Role::MenuItem, cx)
}

fn wait_for_offer(ui: &Ui, expected: &[&str], cx: &mut TestAppContext) {
    let started = std::time::Instant::now();
    while offered(ui, cx) != expected {
        let shown = offered(ui, cx);
        assert!(started.elapsed().as_secs() < 20, "{shown:?}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn tables_are_offered_and_written(cx: &mut TestAppContext) {
    let (_setup, ui) = setup_names(cx);
    write(&ui, "SELECT * FROM ", cx);
    type_text(&ui, "ord", cx);
    wait_for_offer(&ui, &["order lines", "orders", "sales.reorders"], cx);
    // The sidebar has connected for it, and shows no more than before.
    ui.wait_for_rows(&["server, connected"], cx);
    ui.with(cx, |window, cx| window.press("enter", cx));
    assert_eq!(text(&ui, cx), "SELECT * FROM [order lines]");
    assert!(offered(&ui, cx).is_empty());

    write(&ui, "SELECT * FROM ", cx);
    type_text(&ui, "reo", cx);
    wait_for_offer(&ui, &["sales.reorders"], cx);
    ui.with(cx, |window, cx| window.press("enter", cx));
    assert_eq!(text(&ui, cx), "SELECT * FROM sales.reorders");

    write(&ui, "SELECT * FROM sales", cx);
    type_text(&ui, ".", cx);
    wait_for_offer(&ui, &["reorders"], cx);
}

#[gpui_kit::test]
fn columns_come_from_the_tables_of_the_statement(cx: &mut TestAppContext) {
    let (setup, ui) = setup_names(cx);
    write(&ui, "SELECT * FROM Orders WHERE ", cx);
    type_text(&ui, "n", cx);
    wait_for_offer(&ui, &["note"], cx);
    // What is complete leaves Enter to the editor.
    type_text(&ui, "ote", cx);
    wait_for_offer(&ui, &[], cx);
    ui.with(cx, |window, cx| window.press("enter", cx));
    assert_eq!(text(&ui, cx), "SELECT * FROM Orders WHERE note\n");

    write(&ui, "SELECT * FROM orders o JOIN customers c ON o", cx);
    type_text(&ui, ".", cx);
    wait_for_offer(&ui, &["id", "note"], cx);
    ui.with(cx, |window, cx| window.press("escape", cx));
    type_text(&ui, "id = c.n", cx);
    wait_for_offer(&ui, &["name"], cx);

    let asked = setup.driver.state().asked.clone();
    let count = |request: &str| asked.iter().filter(|asked| *asked == request).count();
    assert_eq!(count("tables master"), 1, "{asked:?}");
    assert_eq!(count("master dbo.orders Columns"), 1, "{asked:?}");
}

#[gpui_kit::test]
fn nothing_is_offered_where_no_name_fits(cx: &mut TestAppContext) {
    let (_setup, ui) = setup_names(cx);
    write(&ui, "SELECT * FROM ", cx);
    type_text(&ui, "o", cx);
    wait_for_offer(
        &ui,
        &["order lines", "orders", "customers", "sales.reorders"],
        cx,
    );
    type_text(&ui, " ", cx);
    wait_for_offer(&ui, &[], cx);
    // A comment, and a name that the user gives.
    for start in ["-- from ", "SELECT 1 AS ", "SELECT 'from "] {
        write(&ui, start, cx);
        type_text(&ui, "o", cx);
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            assert!(offered(&ui, cx).is_empty(), "{start}");
        }
    }
}

/// The sidebar could have been closed to end every session on the server.
#[gpui_kit::test]
fn a_connection_that_the_user_closed_stays_closed(cx: &mut TestAppContext) {
    let (setup, ui) = setup_names(cx);
    write(&ui, "SELECT * FROM ", cx);
    type_text(&ui, "r", cx);
    wait_for_offer(
        &ui,
        &["sales.reorders", "customers", "order lines", "orders"],
        cx,
    );
    let sessions = || {
        setup
            .driver
            .sessions
            .load(std::sync::atomic::Ordering::SeqCst)
    };
    assert_eq!(sessions(), 2);
    let [saved] = setup.saved().try_into().unwrap();
    ui.choose(&saved, "Disconnect", cx);
    ui.wait_until("the end", cx, |_| sessions() == 1);
    write(&ui, "SELECT * FROM ", cx);
    type_text(&ui, "r", cx);
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(offered(&ui, cx).is_empty());
    }
    assert_eq!(sessions(), 1);
}
