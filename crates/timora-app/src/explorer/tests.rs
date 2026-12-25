use std::sync::{Arc, atomic::Ordering};

use gpui_kit::{
    TestAppContext,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use timora_drivers::SqlServer;

use crate::{
    connections::SavedConnection,
    testing::{FakeDriver, PASSWORD, Setup, Ui, container},
};

/// A saved connection called `host`, and a server with two databases.
fn setup(host: &str, cx: &mut TestAppContext) -> (Setup, Ui, SavedConnection) {
    setup_with(Setup::new(), host, cx)
}

fn setup_with(setup: Setup, host: &str, cx: &mut TestAppContext) -> (Setup, Ui, SavedConnection) {
    add_table(&setup, "archive", "dbo", "old", 7);
    add_table(&setup, "shop", "dbo", "customers", 12);
    add_table(&setup, "shop", "dbo", "orders", 1_234_567);
    add_table(&setup, "shop", "sales", "leads", 3);
    let ui = setup.open(cx);
    ui.fill_form(host, cx);
    ui.click("save-connection", cx);
    let [saved] = setup.saved().try_into().unwrap();
    (setup, ui, saved)
}

fn add_table(setup: &Setup, database: &str, schema: &str, table: &str, rows: u64) {
    let mut state = setup.driver.state();
    let schemas = state.databases.entry(database.into()).or_default();
    let tables = schemas.entry(schema.into()).or_default();
    tables.push((table.into(), rows));
}

fn hold(setup: &Setup, request: &str) {
    setup.driver.state().held.insert(request.into());
}

fn release(setup: &Setup, request: &str) {
    assert!(setup.driver.state().held.remove(request));
}

fn fail(setup: &Setup, request: &str) {
    let message = "The server is busy".into();
    setup.driver.state().failing.insert(request.into(), message);
}

fn asked(setup: &Setup) -> Vec<String> {
    std::mem::take(&mut setup.driver.state().asked)
}

/// Waits until a request was cancelled on the server.
fn wait_for_cancel(setup: &Setup, ui: &Ui, request: &str, cx: &mut TestAppContext) {
    ui.wait_until("the server to be told", cx, |_| {
        setup
            .driver
            .state()
            .cancelled
            .iter()
            .any(|name| name == request)
    });
}

/// Opens the connection, the database `shop` and its schema `dbo`.
fn expand_tables(ui: &Ui, cx: &mut TestAppContext) {
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);
    ui.click_row("shop", cx);
    ui.wait_for_rows(
        &["server, connected", "archive", "shop", "dbo", "sales"],
        cx,
    );
    ui.click_row("dbo", cx);
}

const WITHOUT_COUNTS: [&str; 7] = [
    "server, connected",
    "archive",
    "shop",
    "dbo",
    "customers",
    "orders",
    "sales",
];

const WITH_COUNTS: [&str; 7] = [
    "server, connected",
    "archive",
    "shop",
    "dbo",
    "customers, ~12 rows",
    "orders, ~1.2M rows",
    "sales",
];

#[gpui_kit::test]
fn each_level_loads_when_it_is_expanded(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    assert_eq!(ui.rows(cx), ["server"]);
    assert!(
        setup.driver.state().password.is_none(),
        "nothing connects yet"
    );

    expand_tables(&ui, cx);
    ui.wait_for_rows(&WITH_COUNTS, cx);

    assert_eq!(setup.driver.state().password.as_deref(), Some(PASSWORD));
    assert_eq!(
        asked(&setup),
        [
            "databases",
            "schemas shop",
            "tables shop.dbo",
            "counts shop.dbo"
        ]
    );

    // Closing and opening again shows what is already known.
    ui.click_row("shop", cx);
    assert_eq!(ui.rows(cx), ["server, connected", "archive", "shop"]);
    ui.click_row("shop", cx);
    assert_eq!(ui.rows(cx), WITH_COUNTS);
    assert!(asked(&setup).is_empty());
}

#[gpui_kit::test]
fn the_keyboard_expands_and_refreshes(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);

    ui.with(cx, |window, cx| window.press("down", cx));
    ui.with(cx, |window, cx| window.press("right", cx));
    ui.wait_for_rows(&["server, connected", "archive", "dbo", "shop"], cx);

    add_table(&setup, "archive", "new", "table", 1);
    ui.with(cx, |window, cx| window.press("f5", cx));
    ui.wait_for_rows(&["server, connected", "archive", "dbo", "new", "shop"], cx);
}

#[gpui_kit::test]
fn a_database_without_schemas_lists_its_tables(cx: &mut TestAppContext) {
    let mut setup = Setup::new();
    setup.driver = Arc::new(FakeDriver {
        without_schemas: true,
        ..FakeDriver::default()
    });
    let (setup, ui, _) = setup_with(setup, "server", cx);

    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);
    ui.click_row("archive", cx);
    ui.wait_for_rows(
        &["server, connected", "archive", "old, ~7 rows", "shop"],
        cx,
    );

    assert_eq!(
        asked(&setup),
        ["databases", "tables archive", "counts archive"]
    );
}

#[gpui_kit::test]
fn an_empty_level_says_so(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    let empty = [("empty".to_owned(), Vec::new())].into();
    setup.driver.state().databases = [("shop".to_owned(), empty)].into();

    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "shop"], cx);
    ui.click_row("shop", cx);
    ui.wait_for_rows(&["server, connected", "shop", "empty"], cx);
    ui.click_row("empty", cx);
    ui.wait_for_rows(&["server, connected", "shop", "empty", "No tables"], cx);
}

#[gpui_kit::test]
fn slow_counts_delay_neither_the_tables_nor_the_next_list(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    hold(&setup, "counts shop.dbo");

    expand_tables(&ui, cx);
    ui.wait_for_rows(&WITHOUT_COUNTS, cx);
    ui.wait_until("the count to start", cx, |_| {
        setup
            .driver
            .state()
            .asked
            .contains(&"counts shop.dbo".into())
    });

    // The session does one thing at a time, so the count has to give way.
    ui.click_row("archive", cx);
    let mut rows = WITHOUT_COUNTS.to_vec();
    rows.insert(2, "dbo");
    ui.wait_for_rows(&rows, cx);
    wait_for_cancel(&setup, &ui, "counts shop.dbo", cx);

    release(&setup, "counts shop.dbo");
    let mut rows = WITH_COUNTS.to_vec();
    rows.insert(2, "dbo");
    ui.wait_for_rows(&rows, cx);
}

#[gpui_kit::test]
fn failed_counts_leave_the_tables_and_say_why(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    fail(&setup, "counts shop.dbo");

    expand_tables(&ui, cx);
    ui.wait_until("the problem", cx, |window| {
        window
            .try_find("explorer-problem")
            .is_some_and(|problem| problem.label() == Some("Row counts are not available"))
    });
    assert_eq!(ui.rows(cx), WITHOUT_COUNTS);

    setup.driver.state().failing.clear();
    ui.click("refresh", cx);
    ui.wait_for_rows(&WITH_COUNTS, cx);
    assert!(!ui.has("explorer-problem", cx));
}

#[gpui_kit::test]
fn a_failed_list_can_be_retried(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    fail(&setup, "schemas shop");

    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);
    ui.click_row("shop", cx);
    ui.wait_for_rows(
        &["server, connected", "archive", "shop", "Couldn’t load"],
        cx,
    );
    assert!(ui.has("explorer-problem", cx));

    setup.driver.state().failing.clear();
    ui.click("retry", cx);
    ui.wait_for_rows(
        &["server, connected", "archive", "shop", "dbo", "sales"],
        cx,
    );
    assert!(!ui.has("explorer-problem", cx));
}

#[gpui_kit::test]
fn refreshing_keeps_what_is_expanded_and_drops_what_is_gone(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    expand_tables(&ui, cx);
    ui.wait_for_rows(&WITH_COUNTS, cx);
    asked(&setup);

    add_table(&setup, "shop", "dbo", "returns", 5);
    setup.driver.state().databases.remove("archive");
    ui.click_row("server", cx);
    ui.click_row("server", cx);
    ui.click("refresh", cx);
    ui.wait_for_rows(
        &[
            "server, connected",
            "shop",
            "dbo",
            "customers, ~12 rows",
            "orders, ~1.2M rows",
            "returns, ~5 rows",
            "sales",
        ],
        cx,
    );

    setup.driver.state().databases.remove("shop");
    ui.click("refresh", cx);
    ui.wait_for_rows(&["server, connected", "No databases"], cx);
}

#[gpui_kit::test]
fn a_late_answer_does_not_replace_a_newer_one(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);

    hold(&setup, "schemas shop");
    ui.click_row("shop", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop", "Loading"], cx);
    ui.wait_until("the first request", cx, |_| {
        setup.driver.state().asked.contains(&"schemas shop".into())
    });
    ui.click("refresh", cx);
    wait_for_cancel(&setup, &ui, "schemas shop", cx);
    assert_eq!(
        ui.rows(cx),
        ["server, connected", "archive", "shop", "Loading"]
    );

    release(&setup, "schemas shop");
    ui.wait_for_rows(
        &["server, connected", "archive", "shop", "dbo", "sales"],
        cx,
    );
}

#[gpui_kit::test]
fn a_slow_list_can_be_cancelled(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    hold(&setup, "schemas shop");
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);
    ui.click_row("shop", cx);
    ui.wait_until("the request", cx, |_| {
        setup.driver.state().asked.contains(&"schemas shop".into())
    });

    ui.click("cancel-loading", cx);
    assert_eq!(ui.rows(cx), ["server, connected", "archive", "shop"]);
    wait_for_cancel(&setup, &ui, "schemas shop", cx);

    // The connection still works.
    release(&setup, "schemas shop");
    ui.click_row("shop", cx);
    ui.wait_for_rows(
        &["server, connected", "archive", "shop", "dbo", "sales"],
        cx,
    );
}

#[gpui_kit::test]
fn a_connection_attempt_can_be_cancelled(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("silent", cx);
    ui.click_row("silent", cx);
    ui.wait_until("the attempt", cx, |_| {
        setup.driver.waiting.load(Ordering::SeqCst) == 1
    });
    assert_eq!(ui.rows(cx), ["silent", "Connecting"]);

    ui.click("cancel-loading", cx);
    assert_eq!(ui.rows(cx), ["silent"]);
    ui.wait_until("the attempt to stop", cx, |_| {
        setup.driver.waiting.load(Ordering::SeqCst) == 0
    });
}

#[gpui_kit::test]
fn an_unreachable_server_is_an_error(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup("unreachable", cx);
    ui.click_row("unreachable", cx);
    ui.wait_for_rows(&["unreachable", "Couldn’t reach the server"], cx);
    assert!(ui.has("explorer-problem", cx));
}

#[gpui_kit::test]
fn a_missing_or_refused_password_is_an_error(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup("server", cx);
    setup.passwords.refuse.set(true);
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server", "No password"], cx);

    setup.passwords.refuse.set(false);
    setup.passwords.saved.borrow_mut().clear();
    ui.click("retry", cx);
    ui.wait_for_rows(&["server", "No password"], cx);
    assert!(
        setup.driver.state().password.is_none(),
        "it did not connect"
    );

    setup
        .passwords
        .saved
        .borrow_mut()
        .insert(saved.id, PASSWORD.into());
    ui.click("retry", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);
}

#[gpui_kit::test]
fn a_lost_connection_is_reported_and_restored(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    expand_tables(&ui, cx);
    ui.wait_for_rows(&WITH_COUNTS, cx);

    setup.driver.state().cut = true;
    ui.click("refresh", cx);
    ui.wait_for_rows(&["server", "Connection lost"], cx);
    assert!(ui.has("explorer-problem", cx));

    // Everything that was open comes back.
    ui.click("retry", cx);
    ui.wait_for_rows(&WITH_COUNTS, cx);
}

#[gpui_kit::test]
fn disconnecting_and_deleting_close_the_session(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup("server", cx);
    let sessions = |count: usize| {
        let sessions = Arc::clone(&setup.driver.sessions);
        move |_: &mut gpui_kit::Window| sessions.load(Ordering::SeqCst) == count
    };
    let connected = ["server, connected", "archive", "shop"];

    ui.click_row("server", cx);
    ui.wait_for_rows(&connected, cx);
    ui.wait_until("one session", cx, sessions(1));
    ui.choose(&saved, "Disconnect", cx);
    assert_eq!(ui.rows(cx), ["server"]);
    ui.wait_until("the session to close", cx, sessions(0));

    // An answer that is on its way must not bring anything back.
    hold(&setup, "databases");
    ui.click_row("server", cx);
    ui.wait_until("the session to open", cx, sessions(1));
    ui.choose(&saved, "Delete…", cx);
    ui.answer("Delete", cx);
    assert!(ui.rows(cx).is_empty());
    release(&setup, "databases");
    ui.wait_until("the session to close", cx, sessions(0));
    assert!(ui.rows(cx).is_empty());
}

#[gpui_kit::test]
fn thousands_of_tables_draw_only_what_is_visible(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    for index in 0..20_000 {
        add_table(&setup, "shop", "dbo", &format!("table {index:05}"), index);
    }
    expand_tables(&ui, cx);
    ui.wait_until("the tables", cx, |window| {
        let rows = window.find_all_by_role(gpui_kit::Role::TreeItem);
        rows.iter()
            .any(|row| row.label() == Some("table 00000, ~0 rows"))
    });
    assert!(ui.rows(cx).len() < 50);
}

/// The whole way to a real server.
#[gpui_kit::test]
fn lists_what_sql_server_contains(cx: &mut TestAppContext) {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let Some(server) = tokio.block_on(container::server()) else {
        return;
    };
    tokio.block_on(create_shop(server));
    let setup = Setup::new();
    let ui = Ui::open(setup.connections_with(Arc::new(SqlServer), cx), cx);
    ui.fill_form(&server.host, cx);
    ui.fill("connection-port", &server.port.to_string(), cx);
    ui.fill("connection-user", &server.user, cx);
    let password = secrecy::ExposeSecret::expose_secret(&server.password);
    ui.fill("connection-password", password, cx);
    ui.click("connection-trust", cx);
    ui.fill("connection-name", "server", cx);
    ui.click("save-connection", cx);

    ui.click_row("server", cx);
    let shows = |label: &'static str| {
        move |window: &mut gpui_kit::Window| {
            let rows = window.find_all_by_role(gpui_kit::Role::TreeItem);
            rows.iter().any(|row| row.label() == Some(label))
        }
    };
    ui.wait_until("the databases", cx, shows("explorer test"));
    ui.click_row("explorer test", cx);
    ui.wait_until("the schemas", cx, shows("sales"));
    ui.click_row("sales", cx);
    ui.wait_until("the tables with estimates", cx, shows("orders, ~1.2K rows"));
}

/// Creates a database with one table of 1234 rows.
async fn create_shop(server: &timora_core::ConnectionOptions) {
    use timora_core::{DriverRuntime, EventKind, QueryRequest};

    let runtime = DriverRuntime::new().unwrap();
    let run = async |options: timora_core::ConnectionOptions, text: &str| {
        let (session, _connecting, mut events) = runtime.open(Arc::new(SqlServer), options);
        let request = session.run_query(QueryRequest::new(text));
        while let Some(event) = events.recv().await {
            if let EventKind::Finished(result) = event.kind {
                result.unwrap();
                if event.request == request.id() {
                    return;
                }
            }
        }
        panic!("the session ended");
    };
    run(server.clone(), "CREATE DATABASE [explorer test]").await;
    let mut inside = server.clone();
    inside.database = Some("explorer test".into());
    run(inside.clone(), "CREATE SCHEMA sales").await;
    run(
        inside,
        "CREATE TABLE sales.orders (id int);
         INSERT sales.orders SELECT TOP 1234 1 FROM sys.all_columns",
    )
    .await;
}

#[gpui_kit::test]
fn an_open_connection_stays_on_the_old_server_until_it_reconnects(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup("server", cx);
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);

    ui.choose(&saved, "Edit…", cx);
    ui.fill("connection-host", "other", cx);
    ui.click("save-connection", cx);
    ui.wait_for_rows(&["other (old details), connected", "archive", "shop"], cx);
    assert!(ui.has("explorer-outdated", cx));
    assert_eq!(setup.driver.state().host.as_deref(), Some("server"));

    ui.choose(&saved, "Reconnect", cx);
    ui.wait_for_rows(&["other, connected", "archive", "shop"], cx);
    assert!(!ui.has("explorer-outdated", cx));
    assert_eq!(setup.driver.state().host.as_deref(), Some("other"));
}

#[gpui_kit::test]
fn a_lost_connection_comes_back_with_the_new_details(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup("server", cx);
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);
    ui.choose(&saved, "Edit…", cx);
    ui.fill("connection-host", "other", cx);
    ui.click("save-connection", cx);

    setup.driver.state().cut = true;
    ui.click_row("shop", cx);
    ui.wait_for_rows(&["other", "Connection lost"], cx);
    ui.choose(&saved, "Connect", cx);
    ui.wait_for_rows(&["other, connected", "archive", "shop"], cx);
    assert_eq!(setup.driver.state().host.as_deref(), Some("other"));
}
