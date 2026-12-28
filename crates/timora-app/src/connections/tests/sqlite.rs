use super::*;

/// Chooses SQLite in the form for a new connection.
fn open_form(ui: &Ui, cx: &mut TestAppContext) {
    ui.click("add-connection", cx);
    ui.click(("connection-kind", 2usize), cx);
}

fn status(ui: &Ui, id: &'static str, expected: &'static str, cx: &mut TestAppContext) {
    ui.wait_until(expected, cx, |window| {
        window
            .try_find(id)
            .is_some_and(|found| found.label() == Some(expected))
    });
}

#[gpui_kit::test]
fn a_file_needs_no_server_and_no_keychain(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    setup.passwords.refuse.set(true);
    let path = setup.folder.path().join("shop.db");
    let path = path.to_str().unwrap();

    // What was typed for a server must not be saved with the file.
    ui.fill_form("db.example.com", cx);
    ui.fill("connection-database", "sales", cx);
    ui.click("connection-trust", cx);
    ui.click(("connection-kind", 2usize), cx);
    for id in ["connection-port", "connection-user", "connection-password"] {
        assert!(!ui.has(id, cx), "{id}");
    }
    ui.click("save-connection", cx);
    assert!(ui.form_is_open(cx), "a server is no file");

    ui.fill("connection-host", path, cx);
    ui.click("test-connection", cx);
    status(&ui, "connection-error", "Couldn’t open the file", cx);
    std::fs::write(path, "").unwrap();
    ui.click("test-connection", cx);
    status(&ui, "test-status", "Connected", cx);
    ui.click("save-connection", cx);

    assert!(!ui.form_is_open(cx));
    let [saved] = setup.saved().try_into().unwrap();
    assert_eq!(
        saved,
        SavedConnection {
            id: saved.id,
            name: "shop.db".into(),
            kind: DatabaseKind::Sqlite,
            host: path.into(),
            port: 0,
            database: None,
            user: String::new(),
            trust_server_certificate: false,
            mongodb: MongoDbSettings::default(),
        }
    );
    assert_eq!(saved.place(), path);

    // The name follows the file until the user gives one.
    ui.choose(&saved, "Edit…", cx);
    ui.fill("connection-host", &path.replace("shop", "store"), cx);
    ui.click("save-connection", cx);
    assert_eq!(setup.saved()[0].name, "store.db");
    assert_eq!(setup.passwords.reads.get(), 0);
}

#[gpui_kit::test]
fn the_port_comes_back_with_a_server(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    open_form(&ui, cx);
    ui.click(("connection-kind", 0usize), cx);
    let port = ui.with(cx, |window, _| {
        window.find("connection-port").value().map(str::to_owned)
    });
    assert_eq!(port.as_deref(), Some("1433"));
}

/// The whole way from the form to the rows of a file.
#[gpui_kit::test]
fn a_file_can_be_browsed(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let path = setup.folder.path().join("shop.db");
    let database = rusqlite::Connection::open(&path).unwrap();
    database
        .execute_batch(
            "CREATE TABLE orders (id INTEGER PRIMARY KEY); INSERT INTO orders VALUES (7)",
        )
        .unwrap();
    let ui = setup.open(cx);
    open_form(&ui, cx);
    ui.fill("connection-host", path.to_str().unwrap(), cx);
    ui.click("save-connection", cx);

    ui.click_row("shop.db", cx);
    ui.wait_for_rows(&["shop.db, connected", "main"], cx);
    ui.open_tables("main", cx);
    ui.wait_for_rows(
        &["shop.db, connected", "main", "Tables", "orders", "Views"],
        cx,
    );
}
