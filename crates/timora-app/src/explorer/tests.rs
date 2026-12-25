use std::sync::{Arc, atomic::Ordering};

use gpui_kit::{
    TestAppContext,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use timora_drivers::SqlServer;

use super::catalog::IDLE;
use crate::{
    connections::SavedConnection,
    testing::{PASSWORD, Setup, Ui, container},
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

/// Opens the connection and the database `shop`.
fn expand_tables(ui: &Ui, cx: &mut TestAppContext) {
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);
    ui.open_tables("shop", cx);
}

/// A schema is named only if it is not the default one.
const WITHOUT_COUNTS: [&str; 7] = [
    "server, connected",
    "archive",
    "shop",
    "Tables",
    "customers",
    "orders",
    "sales.leads",
];

const WITH_COUNTS: [&str; 7] = [
    "server, connected",
    "archive",
    "shop",
    "Tables",
    "customers, ~12 rows",
    "orders, ~1,234,567 rows",
    "sales.leads, ~3 rows",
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
    assert_eq!(asked(&setup), ["databases", "tables shop", "counts shop"]);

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

    for _ in 0..2 {
        ui.with(cx, |window, cx| window.press("down", cx));
        ui.with(cx, |window, cx| window.press("right", cx));
    }
    ui.wait_for_rows(
        &[
            "server, connected",
            "archive",
            "Tables",
            "old, ~7 rows",
            "shop",
        ],
        cx,
    );

    add_table(&setup, "archive", "new", "table", 1);
    ui.with(cx, |window, cx| window.press("f5", cx));
    ui.wait_for_rows(
        &[
            "server, connected",
            "archive",
            "Tables",
            "new.table, ~1 rows",
            "old, ~7 rows",
            "shop",
        ],
        cx,
    );
}

#[gpui_kit::test]
fn tables_with_the_same_name_are_told_apart_and_sorted(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    add_table(&setup, "archive", "Audit", "old", 1);
    add_table(&setup, "archive", "jobs", "old", 2);
    add_table(&setup, "archive", "dbo", "Batches", 3);
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);
    ui.open_tables("archive", cx);
    ui.wait_for_rows(
        &[
            "server, connected",
            "archive",
            "Tables",
            "Audit.old, ~1 rows",
            "Batches, ~3 rows",
            "jobs.old, ~2 rows",
            "old, ~7 rows",
            "shop",
        ],
        cx,
    );
}

#[gpui_kit::test]
fn a_database_without_tables_says_so(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    setup.driver.state().databases = [("shop".to_owned(), Default::default())].into();

    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "shop"], cx);
    ui.open_tables("shop", cx);
    ui.wait_for_rows(&["server, connected", "shop", "Tables", "No tables"], cx);
}

#[gpui_kit::test]
fn slow_counts_delay_neither_the_tables_nor_the_next_list(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    hold(&setup, "counts shop");

    expand_tables(&ui, cx);
    ui.wait_for_rows(&WITHOUT_COUNTS, cx);
    ui.wait_until("the count to start", cx, |_| {
        setup.driver.state().asked.contains(&"counts shop".into())
    });

    // The session does one thing at a time, so the count has to give way.
    ui.open_tables("archive", cx);
    let mut rows = WITHOUT_COUNTS.to_vec();
    rows.splice(2..2, ["Tables", "old"]);
    ui.wait_for_rows(&rows, cx);
    wait_for_cancel(&setup, &ui, "counts shop", cx);

    release(&setup, "counts shop");
    let mut rows = WITH_COUNTS.to_vec();
    rows.splice(2..2, ["Tables", "old, ~7 rows"]);
    ui.wait_for_rows(&rows, cx);
}

#[gpui_kit::test]
fn failed_counts_leave_the_tables_and_say_why(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    fail(&setup, "counts shop");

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
    fail(&setup, "tables shop");

    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);
    ui.open_tables("shop", cx);
    ui.wait_for_rows(
        &[
            "server, connected",
            "archive",
            "shop",
            "Tables",
            "Couldn’t load",
        ],
        cx,
    );
    assert!(ui.has("explorer-problem", cx));

    setup.driver.state().failing.clear();
    ui.click("retry", cx);
    ui.wait_for_rows(&WITH_COUNTS, cx);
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
            "Tables",
            "customers, ~12 rows",
            "orders, ~1,234,567 rows",
            "returns, ~5 rows",
            "sales.leads, ~3 rows",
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

    hold(&setup, "tables shop");
    ui.open_tables("shop", cx);
    ui.wait_for_rows(
        &["server, connected", "archive", "shop", "Tables", "Loading"],
        cx,
    );
    ui.wait_until("the first request", cx, |_| {
        setup.driver.state().asked.contains(&"tables shop".into())
    });
    ui.click("refresh", cx);
    wait_for_cancel(&setup, &ui, "tables shop", cx);
    assert_eq!(
        ui.rows(cx),
        ["server, connected", "archive", "shop", "Tables", "Loading"]
    );

    release(&setup, "tables shop");
    ui.wait_for_rows(&WITH_COUNTS, cx);
}

#[gpui_kit::test]
fn a_slow_list_can_be_cancelled(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup("server", cx);
    hold(&setup, "tables shop");
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);
    ui.open_tables("shop", cx);
    ui.wait_until("the request", cx, |_| {
        setup.driver.state().asked.contains(&"tables shop".into())
    });

    ui.click("cancel-loading", cx);
    assert_eq!(
        ui.rows(cx),
        ["server, connected", "archive", "shop", "Tables"]
    );
    wait_for_cancel(&setup, &ui, "tables shop", cx);

    // The connection still works.
    release(&setup, "tables shop");
    ui.click_row("Tables", cx);
    ui.wait_for_rows(&WITH_COUNTS, cx);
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
    let ui = Ui::open(setup.connections_with(vec![Arc::new(SqlServer)], cx), cx);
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
    ui.open_tables("explorer test", cx);
    ui.wait_until(
        "the tables with estimates",
        cx,
        shows("sales.orders, ~1,234 rows"),
    );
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
    ui.open_tables("shop", cx);
    ui.wait_for_rows(&["other", "Connection lost"], cx);
    ui.choose(&saved, "Connect", cx);
    ui.wait_for_rows(&["other, connected", "archive", "shop"], cx);
    assert_eq!(setup.driver.state().host.as_deref(), Some("other"));
}

/// A server like Azure SQL Database, with `database` in the saved connection.
fn setup_separate(database: &str, cx: &mut TestAppContext) -> (Setup, Ui) {
    let setup = Setup::new();
    {
        let mut state = setup.driver.state();
        state.separate = true;
        state.databases.insert("master".into(), Default::default());
    }
    add_table(&setup, "archive", "dbo", "old", 7);
    add_table(&setup, "shop", "dbo", "customers", 12);
    add_table(&setup, "shop", "sales", "leads", 3);
    let ui = setup.open(cx);
    ui.fill_form("server", cx);
    ui.fill("connection-database", database, cx);
    ui.click("save-connection", cx);
    (setup, ui)
}

const SEPARATE_SHOP: [&str; 7] = [
    "server, connected",
    "archive",
    "master",
    "shop",
    "Tables",
    "customers, ~12 rows",
    "sales.leads, ~3 rows",
];

fn wait_for_sessions(setup: &Setup, ui: &Ui, count: usize, cx: &mut TestAppContext) {
    ui.wait_until("the number of sessions", cx, |_| {
        setup.driver.sessions.load(Ordering::SeqCst) == count
    });
}

#[gpui_kit::test]
fn on_azure_each_opened_database_has_a_connection(cx: &mut TestAppContext) {
    let (setup, ui) = setup_separate("", cx);
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "master", "shop"], cx);
    assert_eq!(asked(&setup), ["connect master", "databases"]);

    ui.open_tables("shop", cx);
    ui.wait_for_rows(&SEPARATE_SHOP, cx);
    assert_eq!(
        asked(&setup),
        ["connect shop", "tables shop", "counts shop"]
    );
    wait_for_sessions(&setup, &ui, 2, cx);

    // It is closed when it is not used, and what it listed stays.
    cx.executor().advance_clock(IDLE);
    wait_for_sessions(&setup, &ui, 1, cx);
    assert_eq!(ui.rows(cx), SEPARATE_SHOP);
    ui.click("refresh", cx);
    ui.wait_until("the list again", cx, |_| {
        setup.driver.state().asked.contains(&"counts shop".into())
    });
    assert_eq!(
        asked(&setup),
        ["connect shop", "tables shop", "counts shop"]
    );

    let [saved] = setup.saved().try_into().unwrap();
    ui.choose(&saved, "Disconnect", cx);
    wait_for_sessions(&setup, &ui, 0, cx);
}

#[gpui_kit::test]
fn on_azure_a_refused_database_does_not_stop_the_others(cx: &mut TestAppContext) {
    let (setup, ui) = setup_separate("", cx);
    fail(&setup, "connect archive");
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "master", "shop"], cx);

    ui.open_tables("archive", cx);
    let refused = [
        "server, connected",
        "archive",
        "Tables",
        "Sign-in failed",
        "master",
        "shop",
    ];
    ui.wait_for_rows(&refused, cx);
    ui.open_tables("shop", cx);
    ui.wait_for_rows(&[refused.as_slice(), &SEPARATE_SHOP[4..]].concat(), cx);

    setup.driver.state().failing.clear();
    ui.click("retry", cx);
    ui.wait_for_rows(
        &[
            "server, connected",
            "archive",
            "Tables",
            "old, ~7 rows",
            "master",
            "shop",
            "Tables",
            "customers, ~12 rows",
            "sales.leads, ~3 rows",
        ],
        cx,
    );
}

#[gpui_kit::test]
fn on_azure_connecting_to_a_database_can_be_cancelled(cx: &mut TestAppContext) {
    let (setup, ui) = setup_separate("", cx);
    hold(&setup, "connect shop");
    ui.click_row("server", cx);
    let closed = ["server, connected", "archive", "master", "shop"];
    ui.wait_for_rows(&closed, cx);
    ui.open_tables("shop", cx);
    ui.wait_for_rows(&[closed.as_slice(), &["Tables", "Connecting"]].concat(), cx);
    let waiting = |count| {
        let waiting = Arc::clone(&setup.driver.waiting);
        move |_: &mut gpui_kit::Window| waiting.load(Ordering::SeqCst) == count
    };
    ui.wait_until("the attempt", cx, waiting(1));

    ui.click("cancel-loading", cx);

    ui.wait_for_rows(&[closed.as_slice(), &["Tables"]].concat(), cx);
    ui.wait_until("the attempt to stop", cx, waiting(0));
}

#[gpui_kit::test]
fn on_azure_a_lost_connection_to_a_database_is_opened_again(cx: &mut TestAppContext) {
    let (setup, ui) = setup_separate("", cx);
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "master", "shop"], cx);
    ui.open_tables("shop", cx);
    ui.wait_for_rows(&SEPARATE_SHOP, cx);

    setup.driver.state().cut = true;
    ui.click("refresh", cx);
    ui.wait_for_rows(&[&SEPARATE_SHOP[..5], &["Connection lost"]].concat(), cx);
    ui.click("retry", cx);
    ui.wait_for_rows(&SEPARATE_SHOP, cx);
}

#[gpui_kit::test]
fn on_azure_all_databases_are_listed_next_to_the_saved_one(cx: &mut TestAppContext) {
    let (setup, ui) = setup_separate("shop", cx);
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "master", "shop"], cx);
    assert_eq!(
        asked(&setup),
        ["connect shop", "connect master", "databases"]
    );
    wait_for_sessions(&setup, &ui, 1, cx);

    // It is open already.
    ui.open_tables("shop", cx);
    ui.wait_until("the tables", cx, |_| {
        setup.driver.state().asked == ["tables shop", "counts shop"]
    });
}

#[gpui_kit::test]
fn on_azure_a_user_of_one_database_sees_that_one(cx: &mut TestAppContext) {
    let (setup, ui) = setup_separate("shop", cx);
    fail(&setup, "connect master");
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "shop"], cx);
    assert_eq!(
        ui.label("explorer-problem", cx).as_deref(),
        Some("Other databases are not listed")
    );
    ui.open_tables("shop", cx);
    ui.wait_for_rows(
        &[
            "server, connected",
            "shop",
            "Tables",
            "customers, ~12 rows",
            "sales.leads, ~3 rows",
        ],
        cx,
    );
    wait_for_sessions(&setup, &ui, 1, cx);
}

#[gpui_kit::test]
fn folders_show_what_else_a_database_contains(cx: &mut TestAppContext) {
    let setup = Setup::new();
    {
        let mut state = setup.driver.state();
        state.many_folders = true;
        let objects = &mut state.objects;
        objects.insert("shop Views".into(), vec![("recent", "")]);
        objects.insert("shop Users".into(), vec![("reader", "sql user")]);
        objects.insert(
            "shop dbo.orders Columns".into(),
            // Not in the order of the alphabet.
            vec![("id", "int, primary key"), ("at", "date")],
        );
    }
    let (setup, ui, _) = setup_with(setup, "server", cx);
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "archive", "shop"], cx);
    asked(&setup);
    ui.click_row("shop", cx);
    let folders = ["Tables", "Views", "Security"];
    let closed = [
        &["server, connected", "archive", "shop"],
        folders.as_slice(),
    ]
    .concat();
    assert_eq!(ui.rows(cx), closed);
    ui.click_row("Security", cx);
    assert_eq!(ui.rows(cx)[6..], ["Users"]);
    assert!(asked(&setup).is_empty(), "every database has these");

    ui.click_row("Users", cx);
    ui.wait_for_rows(
        &[closed.as_slice(), &["Users", "reader, sql user"]].concat(),
        cx,
    );
    ui.click_row("Security", cx);
    ui.click_row("Views", cx);
    ui.wait_until("the view", cx, |_| {
        setup.driver.state().asked.contains(&"shop Views".into())
    });
    let views = [&closed[..5], &["recent", "Security"]].concat();
    ui.wait_for_rows(&views, cx);
    ui.click_row("Views", cx);

    ui.click_row("Tables", cx);
    ui.wait_until("the counts", cx, |window| {
        let rows = window.find_all_by_role(gpui_kit::Role::TreeItem);
        rows.iter()
            .any(|row| row.label() == Some("orders, ~1,234,567 rows"))
    });
    ui.click_row("orders", cx);
    ui.click_row("Columns", cx);
    let shown = [
        "server, connected",
        "archive",
        "shop",
        "Tables",
        "customers, ~12 rows",
        "orders, ~1,234,567 rows",
        "Columns",
        "id, int, primary key",
        "at, date",
        "Keys",
        "sales.leads, ~3 rows",
        "Views",
        "Security",
    ];
    ui.wait_for_rows(&shown, cx);
    ui.click_row("Keys", cx);
    ui.wait_for_rows(
        &[&shown[..10], &["Nothing here"], &shown[10..]].concat(),
        cx,
    );
    ui.click_row("Keys", cx);

    // A table that is gone takes with it what was below.
    setup
        .driver
        .state()
        .databases
        .get_mut("shop")
        .unwrap()
        .remove("dbo");
    ui.click_row("Tables", cx);
    ui.click_row("Tables", cx);
    ui.click("refresh", cx);
    ui.wait_for_rows(
        &[&shown[..4], &["sales.leads, ~3 rows", "Views", "Security"]].concat(),
        cx,
    );
}

#[gpui_kit::test]
fn a_table_has_a_menu(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup("server", cx);
    expand_tables(&ui, cx);
    ui.wait_for_rows(&WITH_COUNTS, cx);
    let menu = format!(
        "menu-{}/\"shop\"/Tables/Some(\"sales\")/\"leads\"",
        saved.id
    );
    ui.pick(gpui_kit::SharedString::from(menu), "Select Top 100", cx);
    ui.wait_until("the query", cx, |_| {
        let query = "query columns id\nrow 1\nprint sales.leads";
        setup.driver.state().asked.contains(&query.into())
    });
    // Opening the menu does not also expand the table.
    assert_eq!(ui.rows(cx), WITH_COUNTS);
}
