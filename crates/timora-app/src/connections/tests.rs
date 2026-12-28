use std::{fs, sync::atomic::Ordering};

use gpui_kit::{TestAppContext, Window, test::TestWindowExt as _};
use secrecy::ExposeSecret as _;
use timora_drivers::SqlServer;

use super::*;
use crate::testing::{PASSWORD, Setup, Ui, container};

#[gpui_kit::test]
fn a_connection_is_saved_without_its_password(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);

    ui.fill_form("db.example.com", cx);
    ui.fill("connection-port", "14330", cx);
    ui.fill("connection-database", "sales", cx);
    ui.fill("connection-name", "Sales", cx);
    ui.click("save-connection", cx);

    assert!(!ui.form_is_open(cx), "the form closes");
    assert_eq!(ui.rows(cx), ["Sales"]);
    let [saved] = setup.saved().try_into().unwrap();
    assert_eq!(
        saved,
        SavedConnection {
            id: saved.id,
            name: "Sales".into(),
            kind: DatabaseKind::SqlServer,
            host: "db.example.com".into(),
            port: 14330,
            database: Some("sales".into()),
            user: "reader".into(),
            trust_server_certificate: false,
            mongodb: MongoDbSettings::default(),
        }
    );
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], PASSWORD);
    for entry in fs::read_dir(setup.folder.path()).unwrap() {
        let contents = fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!contents.contains(PASSWORD));
    }
}

#[gpui_kit::test]
fn enter_saves_and_the_name_defaults_to_the_server(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);

    ui.fill_form("localhost", cx);
    ui.with(cx, |window, cx| window.press("enter", cx));

    assert_eq!(ui.rows(cx), ["localhost"]);
}

#[gpui_kit::test]
fn an_incomplete_form_is_not_saved_or_tested(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);

    ui.click("add-connection", cx);
    ui.with(cx, |window, _| {
        assert_eq!(window.find("connection-host").focused(), Some(true));
    });
    ui.click("save-connection", cx);
    ui.click("test-connection", cx);
    assert!(ui.form_is_open(cx));
    assert!(ui.has("test-connection", cx), "no test is running");

    ui.fill("connection-host", "localhost", cx);
    ui.fill("connection-user", "reader", cx);
    ui.fill("connection-password", PASSWORD, cx);
    for port in ["0", "65536", "abc"] {
        ui.fill("connection-port", port, cx);
        ui.click("save-connection", cx);
        assert!(ui.form_is_open(cx), "port {port}");
    }
    assert!(setup.saved().is_empty());
    assert!(setup.passwords.saved.borrow().is_empty());
}

#[gpui_kit::test]
fn a_refusing_keychain_is_an_error_and_nothing_is_saved(cx: &mut TestAppContext) {
    let setup = Setup::new();
    setup.passwords.refuse.set(true);
    let ui = setup.open(cx);

    ui.fill_form("localhost", cx);
    ui.click("save-connection", cx);

    assert!(ui.has("connection-error", cx));
    assert!(setup.saved().is_empty());

    setup.passwords.refuse.set(false);
    ui.click("save-connection", cx);
    assert_eq!(ui.rows(cx), ["localhost"], "trying again works");
}

#[gpui_kit::test]
fn a_password_is_removed_when_the_file_cannot_be_written(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    // Works for root too, unlike taking away permissions.
    fs::create_dir(setup.file()).unwrap();

    ui.fill_form("localhost", cx);
    ui.click("save-connection", cx);

    assert!(ui.has("connection-error", cx));
    assert!(ui.rows(cx).is_empty());
    assert!(setup.passwords.saved.borrow().is_empty());
}

#[gpui_kit::test]
fn deleting_asks_first_and_removes_the_password(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    for host in ["first", "second"] {
        ui.fill_form(host, cx);
        ui.click("save-connection", cx);
    }
    let [first, second] = setup.saved().try_into().unwrap();

    ui.choose(&first, "Delete…", cx);
    ui.answer("Cancel", cx);
    assert_eq!(ui.rows(cx), ["first", "second"]);

    ui.choose(&first, "Delete…", cx);
    ui.answer("Delete", cx);
    assert_eq!(ui.rows(cx), ["second"]);
    assert_eq!(setup.saved(), std::slice::from_ref(&second));
    let passwords = setup.passwords.saved.borrow();
    assert_eq!(passwords.keys().collect::<Vec<_>>(), [&second.id]);
}

#[gpui_kit::test]
fn a_connection_stays_when_its_password_cannot_be_deleted(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.fill_form("localhost", cx);
    ui.click("save-connection", cx);
    let [saved] = setup.saved().try_into().unwrap();

    setup.passwords.refuse.set(true);
    ui.choose(&saved, "Delete…", cx);
    ui.answer("Delete", cx);

    assert_eq!(ui.rows(cx), ["localhost"]);
    assert_eq!(setup.saved(), [saved]);
    ui.with(cx, |window, cx| {
        use gpui_kit::component::WindowExt as _;
        assert_eq!(window.notifications(cx).len(), 1, "the user sees why");
    });
}

#[gpui_kit::test]
fn a_damaged_file_is_reported(cx: &mut TestAppContext) {
    let setup = Setup::new();
    fs::write(setup.file(), "not JSON").unwrap();

    let ui = setup.open(cx);

    assert!(ui.has("connections-notice", cx));
    let kept = setup.folder.path().join("connections.damaged.json");
    assert_eq!(fs::read_to_string(kept).unwrap(), "not JSON");
}

#[gpui_kit::test]
fn a_failed_test_shows_why_until_the_form_changes(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);

    ui.fill_form("unreachable", cx);
    ui.click("test-connection", cx);
    ui.wait_until("the test to fail", cx, |window| {
        window.try_find("connection-error").is_some()
    });

    ui.fill("connection-host", "other", cx);
    assert!(!ui.has("connection-error", cx));
    assert!(setup.saved().is_empty(), "testing does not save");
}

#[gpui_kit::test]
fn a_running_test_stops_when_cancelled_or_closed(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    let waiting = |count: usize| {
        let waiting = Arc::clone(&setup.driver.waiting);
        move |_: &mut Window| waiting.load(Ordering::SeqCst) == count
    };

    ui.fill_form("silent", cx);
    ui.click("test-connection", cx);
    ui.wait_until("the test to start", cx, waiting(1));
    ui.click("cancel-test", cx);
    ui.wait_until("the driver to stop", cx, waiting(0));
    assert!(ui.has("test-connection", cx), "it can be tested again");

    ui.click("test-connection", cx);
    ui.wait_until("the test to start again", cx, waiting(1));
    ui.with(cx, |window, cx| window.press("escape", cx));
    ui.wait_until("the driver to stop with the form", cx, |window| {
        waiting(0)(window)
    });
}

/// The whole way from the form to a real server.
#[gpui_kit::test]
fn tests_a_connection_to_sql_server(cx: &mut TestAppContext) {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let Some(server) = tokio.block_on(container::server()) else {
        return;
    };
    let setup = Setup::new();
    let connections = setup.connections_with(vec![Arc::new(SqlServer)], cx);
    let ui = Ui::open(connections, cx);
    let expect_error = |title: &'static str, cx: &mut TestAppContext| {
        ui.click("test-connection", cx);
        ui.wait_until(title, cx, |window| {
            window
                .try_find("connection-error")
                .is_some_and(|alert| alert.label() == Some(title))
        });
    };

    ui.fill_form(&server.host, cx);
    ui.fill("connection-port", &server.port.to_string(), cx);
    ui.fill("connection-user", &server.user, cx);
    expect_error("The server’s certificate is not trusted", cx);

    ui.click("connection-trust", cx);
    expect_error("Sign-in failed", cx);

    ui.fill("connection-password", server.password.expose_secret(), cx);
    ui.click("test-connection", cx);
    ui.wait_until("the test to pass", cx, |window| {
        window.find("test-status").label() == Some("Connected")
    });

    // Nothing listens on the reserved port 1.
    ui.fill("connection-port", "1", cx);
    expect_error("Couldn’t reach the server", cx);
}

/// A saved connection, whose form for editing is open.
fn edit(setup: &Setup, ui: &Ui, cx: &mut TestAppContext) -> SavedConnection {
    ui.fill_form("db.example.com", cx);
    ui.fill("connection-database", "sales", cx);
    ui.click("save-connection", cx);
    let [saved] = setup.saved().try_into().unwrap();
    ui.choose(&saved, "Edit…", cx);
    saved
}

#[gpui_kit::test]
fn editing_keeps_the_password_without_reading_it(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    let saved = edit(&setup, &ui, cx);

    ui.with(cx, |window, _| {
        let value = |id: &'static str| window.find(id).value().unwrap_or_default().to_owned();
        assert_eq!(value("connection-host"), "db.example.com");
        assert_eq!(value("connection-port"), "1433");
        assert_eq!(value("connection-user"), "reader");
        assert_eq!(value("connection-database"), "sales");
        assert_eq!(value("connection-name"), "", "it follows the server");
        assert_eq!(value("connection-password"), "");
    });
    ui.fill("connection-host", "new.example.com", cx);
    ui.fill("connection-user", "writer", cx);
    ui.click("save-connection", cx);

    assert!(!ui.form_is_open(cx));
    assert_eq!(ui.rows(cx), ["new.example.com"]);
    let changed = SavedConnection {
        name: "new.example.com".into(),
        host: "new.example.com".into(),
        user: "writer".into(),
        ..saved.clone()
    };
    assert_eq!(setup.saved(), [changed]);
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], PASSWORD);
    assert_eq!(setup.passwords.reads.get(), 0);
}

#[gpui_kit::test]
fn a_changed_password_replaces_the_saved_one(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    let saved = edit(&setup, &ui, cx);

    ui.fill("connection-password", "Another-1", cx);
    ui.click("save-connection", cx);

    assert!(!ui.form_is_open(cx));
    let passwords = setup.passwords.saved.borrow();
    assert_eq!(passwords.len(), 1);
    assert_eq!(passwords[&saved.id], "Another-1");
    assert_eq!(setup.saved(), [saved]);
}

#[gpui_kit::test]
fn a_refusing_keychain_or_file_leaves_everything_as_it_was(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    let saved = edit(&setup, &ui, cx);
    ui.fill("connection-host", "new.example.com", cx);
    ui.fill("connection-password", "Another-1", cx);

    setup.passwords.refuse.set(true);
    ui.click("save-connection", cx);
    assert!(ui.has("connection-error", cx));
    assert_eq!(setup.saved(), std::slice::from_ref(&saved));
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], PASSWORD);

    // Works for root too, unlike taking away permissions.
    setup.passwords.refuse.set(false);
    let blocked = setup.folder.path().join("connections.json.new");
    fs::create_dir(&blocked).unwrap();
    ui.click("save-connection", cx);
    assert!(ui.has("connection-error", cx));
    assert_eq!(setup.saved(), std::slice::from_ref(&saved));
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], PASSWORD);

    fs::remove_dir(&blocked).unwrap();
    ui.click("save-connection", cx);
    assert_eq!(ui.rows(cx), ["new.example.com"], "trying again works");
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], "Another-1");
}

#[gpui_kit::test]
fn editing_a_connection_deleted_elsewhere_is_an_error(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    edit(&setup, &ui, cx);
    ConnectionFile::at(setup.file()).change(Vec::clear).unwrap();

    ui.click("save-connection", cx);
    assert!(ui.has("connection-error", cx));
    assert!(setup.saved().is_empty(), "it does not come back");
}

#[gpui_kit::test]
fn testing_an_edited_connection_uses_the_saved_password(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    edit(&setup, &ui, cx);
    let test = |cx: &mut TestAppContext| {
        ui.click("test-connection", cx);
        ui.wait_until("the test to end", cx, |window| {
            window.try_find("test-connection").is_some()
        });
        ui.label("test-status", cx).unwrap_or_default()
    };

    ui.fill("connection-host", "new.example.com", cx);
    assert_eq!(setup.passwords.reads.get(), 0);
    assert_eq!(test(cx), "Connected");
    assert_eq!(setup.passwords.reads.get(), 1);
    assert_eq!(setup.driver.state().password.as_deref(), Some(PASSWORD));
    assert_eq!(
        setup.driver.state().host.as_deref(),
        Some("new.example.com")
    );

    ui.fill("connection-password", "Another-1", cx);
    assert_eq!(test(cx), "Connected");
    assert_eq!(setup.passwords.reads.get(), 1);
    assert_eq!(setup.driver.state().password.as_deref(), Some("Another-1"));

    ui.with(cx, |window, cx| {
        window.click("connection-password", cx);
        window.press("secondary-a", cx);
        window.press("backspace", cx);
    });
    setup.passwords.refuse.set(true);
    test(cx);
    assert_eq!(
        ui.label("connection-error", cx).as_deref(),
        Some("No password")
    );
}

fn paste(ui: &Ui, text: &str, cx: &mut TestAppContext) {
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.into()));
    ui.click("paste-connection-string", cx);
}

fn values(ui: &Ui, cx: &mut TestAppContext) -> [String; 4] {
    ui.with(cx, |window, _| {
        ["host", "port", "user", "database"].map(|field| {
            let id = gpui_kit::SharedString::from(format!("connection-{field}"));
            window.find(id).value().unwrap_or_default().to_owned()
        })
    })
}

#[gpui_kit::test]
fn a_connection_string_fills_the_form(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.click("add-connection", cx);

    paste(
        &ui,
        &format!(
            "Server=tcp:db.example.com,1444;Initial Catalog=orders;User ID=writer;\
             Password=\"{PASSWORD};\";TrustServerCertificate=True;Connection Timeout=60;"
        ),
        cx,
    );

    assert_eq!(
        values(&ui, cx),
        ["db.example.com", "1444", "writer", "orders"]
    );
    assert!(!ui.has("connection-string", cx), "there is nothing to say");
    ui.click("save-connection", cx);
    assert!(!ui.form_is_open(cx));
    let [saved] = setup.saved().try_into().unwrap();
    assert!(saved.trust_server_certificate);
    assert_eq!(
        setup.passwords.saved.borrow()[&saved.id],
        format!("{PASSWORD};")
    );
    let file = fs::read_to_string(setup.file()).unwrap();
    assert!(!file.contains(PASSWORD));
}

#[gpui_kit::test]
fn a_hidden_password_is_left_to_the_user(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.click("add-connection", cx);

    paste(
        &ui,
        "Data Source=db.example.com;UID=writer;PWD=******;Integrated Security=True",
        cx,
    );

    assert_eq!(values(&ui, cx), ["db.example.com", "1433", "writer", ""]);
    let note = ui.label("connection-string", cx).unwrap();
    assert!(note.contains("Integrated Security"), "{note}");
    ui.with(cx, |window, cx| {
        assert_eq!(window.find("connection-password").focused(), Some(true));
        window.input(PASSWORD, cx);
    });
    ui.click("save-connection", cx);
    let [saved] = setup.saved().try_into().unwrap();
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], PASSWORD);
}

#[gpui_kit::test]
fn a_connection_string_in_the_server_field_fills_the_form(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.click("add-connection", cx);
    let into_host = |text: &str, cx: &mut TestAppContext| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.into()));
        ui.with(cx, |window, cx| {
            window.click("connection-host", cx);
            window.press("secondary-a", cx);
            window.press("secondary-v", cx);
        });
    };

    into_host("Server=db.example.com;Database=orders;User ID=writer", cx);
    assert_eq!(
        values(&ui, cx),
        ["db.example.com", "1433", "writer", "orders"]
    );

    // Neither the field nor the error keeps any of a string that is broken.
    into_host("Server=other;Password=half;secret", cx);
    assert_eq!(values(&ui, cx)[0], "");
    let error = ui.label("connection-string", cx).unwrap();
    assert!(
        !error.contains("half") && !error.contains("secret"),
        "{error}"
    );
    ui.with(cx, |window, cx| {
        window.click("connection-host", cx);
        window.press("secondary-z", cx);
    });
    assert_eq!(values(&ui, cx)[0], "", "undo does not bring it back");
}

#[gpui_kit::test]
fn other_text_in_the_clipboard_changes_nothing(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.fill_form("db.example.com", cx);
    paste(&ui, "SELECT 1; SELECT 2", cx);
    assert_eq!(values(&ui, cx)[0], "db.example.com");
    assert!(ui.has("connection-string", cx));
}

#[gpui_kit::test]
fn the_server_can_be_written_as_in_other_tools(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.fill_form("tcp:db.example.com,1444", cx);
    ui.click("test-connection", cx);
    ui.wait_until("the test to pass", cx, |window| {
        window.find("test-status").label() == Some("Connected")
    });
    assert_eq!(setup.driver.state().host.as_deref(), Some("db.example.com"));
    assert_eq!(values(&ui, cx)[..2], ["db.example.com", "1444"]);
    ui.fill("connection-host", "host\\instance", cx);
    ui.click("save-connection", cx);
    assert!(ui.form_is_open(cx), "a named instance cannot be found");
    ui.fill("connection-host", "tcp:db.example.com", cx);
    ui.click("save-connection", cx);
    let [saved] = setup.saved().try_into().unwrap();
    assert_eq!(
        (saved.name.as_str(), saved.host.as_str(), saved.port),
        ("db.example.com", "db.example.com", 1444)
    );
}

mod cosmos;
mod mongo;
mod mysql;
mod postgres;
mod sqlite;
