//! The whole way to a real PostgreSQL server.

use timora_drivers::PostgreSql;

use super::*;
use crate::testing::postgres_container;

#[gpui_kit::test]
fn works_with_a_postgresql_server(cx: &mut TestAppContext) {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let Some(server) = tokio.block_on(postgres_container::server()) else {
        return;
    };
    let setup = Setup::new();
    let drivers: Vec<Arc<dyn timora_core::Driver>> =
        vec![Arc::new(SqlServer), Arc::new(PostgreSql)];
    let ui = Ui::open(setup.connections_with(drivers, cx), cx);

    ui.click("start-query", cx);
    ui.click("add-connection", cx);
    ui.click(("connection-kind", 1usize), cx);
    ui.fill("connection-host", &server.host, cx);
    ui.fill("connection-port", &server.port.to_string(), cx);
    ui.fill("connection-user", &server.user, cx);
    ui.fill("connection-password", "Not-this-one", cx);
    ui.fill("connection-name", "server", cx);
    ui.click("test-connection", cx);
    wait_for_label(&ui, "connection-error", "Sign-in failed", cx);
    ui.fill("connection-password", server.password.expose_secret(), cx);
    ui.click("test-connection", cx);
    wait_for_label(&ui, "test-status", "Connected", cx);
    ui.click("save-connection", cx);
    ui.pick("choose-connection", "server", cx);
    wait_for_label(&ui, "choose-database", "Database: postgres", cx);

    run(
        &ui,
        "CREATE TABLE customers (id int PRIMARY KEY, name text);\n\
         INSERT INTO customers VALUES (1, 'Şule'), (2, NULL);\n\
         ANALYZE customers;\n\
         CREATE DATABASE shop;\n\
         SELECT * FROM customers ORDER BY id",
        cx,
    );
    wait_for_status(&ui, "Completed · 2 rows · ", cx);
    assert_eq!(cells(&ui, cx), ["1", "Şule", "2", "NULL"]);

    // The session goes on after an error and a cancelled query.
    run(&ui, "CREATE TEMP TABLE kept (id int);\nSELECT missing", cx);
    wait_for_status(&ui, "Failed · ", cx);
    let shown = messages(&ui, cx);
    assert_eq!(
        shown.last().map(String::as_str),
        Some("Error, line 2: column \"missing\" does not exist")
    );
    run(&ui, "SELECT pg_sleep(60)", cx);
    wait_for_status(&ui, "Running · 1 s", cx);
    ui.click("cancel-query", cx);
    wait_for_status(&ui, "Cancelled · ", cx);
    run(&ui, "SELECT count(*) FROM kept", cx);
    wait_for_status(&ui, "Completed · 1 row · ", cx);
    assert_eq!(cells(&ui, cx), ["0"]);

    // Every row goes to the file, not only those that are shown.
    run(&ui, "SELECT generate_series(1, 20000) AS id", cx);
    wait_for_status(&ui, "Completed · 1,000 rows · ", cx);
    let path = setup.folder.path().join("a.csv");
    ui.pick("export-result", "CSV…", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 20,000 rows to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.lines().count(), 20_001);

    let shows = |label: &'static str| {
        move |window: &mut Window| {
            let rows = window.find_all_by_role(Role::TreeItem);
            rows.iter().any(|row| row.label() == Some(label))
        }
    };
    ui.click_row("server", cx);
    ui.wait_until("the databases", cx, shows("shop"));
    ui.open_tables("postgres", cx);
    ui.wait_until("the counts", cx, shows("customers, ~2 rows"));
    let [saved] = setup.saved().try_into().unwrap();
    let menu = format!(
        "menu-{}/\"postgres\"/Tables/Some(\"public\")/\"customers\"",
        saved.id
    );
    ui.pick(gpui_kit::SharedString::from(menu), "Edit Data", cx);
    wait_for_label(&ui, "rows-summary", "2 rows", cx);
    let name = ui.with(cx, |window, _| {
        let cells = window.find_all_by_role(Role::GridCell);
        let cell = cells.iter().find(|cell| cell.label() == Some("Şule"));
        cell.expect("the name").bounds().center()
    });
    ui.with(cx, |window, cx| click_at(name, window, cx));
    ui.with(cx, |window, cx| {
        window.press("secondary-a", cx);
        window.input("Ayşe", cx);
    });
    ui.click("save-changes", cx);
    ui.wait_until("the change", cx, |window| {
        let cells = window.find_all_by_role(Role::GridCell);
        window.try_find("save-changes").is_none()
            || cells.iter().any(|cell| cell.label() == Some("Ayşe"))
    });
    ui.click("new-query", cx);
    run(&ui, "SELECT name FROM customers WHERE id = 1", cx);
    wait_for_status(&ui, "Completed · 1 row · ", cx);
    assert_eq!(cells(&ui, cx), ["Ayşe"]);

    // Another database is another session.
    ui.pick("choose-database", "shop", cx);
    run(&ui, "SELECT current_database()", cx);
    wait_for_status(&ui, "Completed · 1 row · ", cx);
    assert_eq!(cells(&ui, cx), ["shop"]);
}

/// Both are SQL, so the kind of the tab alone does not say it.
#[gpui_kit::test]
fn the_colours_follow_the_connection(cx: &mut TestAppContext) {
    let (window, pane) = open_pane(cx);
    cx.update_window(window.into(), |_, window, cx| {
        let tab = pane.read(cx).tabs[0].view.query().expect("a query").clone();
        assert_eq!(tab.read(cx).document.colours_of, None);
        for kind in [DatabaseKind::SqlServer, DatabaseKind::PostgreSql] {
            let connection = SavedConnection {
                id: crate::connections::ConnectionId::new(),
                name: "server".into(),
                kind,
                host: "127.0.0.1".into(),
                port: 1,
                database: None,
                user: "reader".into(),
                trust_server_certificate: false,
                mongodb: Default::default(),
            };
            let target = tab::Target {
                connection,
                database: None,
                table: None,
            };
            tab.update(cx, |tab, cx| {
                tab.start(target, "SELECT 1".into(), window, cx);
                assert_eq!(tab.document.colours_of, Some(kind));
            });
        }
    })
    .expect("the window is open");
}
