//! The whole way to a real MongoDB server.

use mongodb::{
    Client,
    bson::{Document, doc, oid::ObjectId},
};
use timora_core::ConnectionOptions;
use timora_drivers::MongoDb;

use super::*;
use crate::testing::mongo_container;

async fn create_shop(server: &ConnectionOptions, database: &str) {
    let password = percent_encoding::utf8_percent_encode(
        server.password.expose_secret(),
        percent_encoding::NON_ALPHANUMERIC,
    );
    let address = format!(
        "mongodb://{}:{password}@{}:{}",
        server.user, server.host, server.port
    );
    let shop = Client::with_uri_str(address)
        .await
        .unwrap()
        .database(database);
    let id = ObjectId::parse_str("65f0c1a2b3c4d5e6f7a8b9c0").unwrap();
    let customers = [
        doc! { "_id": id, "name": "Şule", "visits": i64::MAX },
        doc! { "_id": 2, "name": null, "address": { "city": "İzmir" } },
    ];
    shop.collection::<Document>("customers")
        .insert_many(customers)
        .await
        .unwrap();
    let orders = (0..2_500).map(|number| match number {
        2_400 => doc! { "_id": number, "late": true },
        _ => doc! { "_id": number },
    });
    shop.collection::<Document>("order lines")
        .insert_many(orders)
        .await
        .unwrap();
}

fn row_center(ui: &Ui, name: &str, cx: &mut TestAppContext) -> gpui_kit::Point<gpui_kit::Pixels> {
    ui.with(cx, |window, _| {
        let rows = window.find_all_by_role(Role::TreeItem);
        let row = rows
            .iter()
            .find(|row| row.label().unwrap_or_default().starts_with(name));
        row.expect(name).bounds().center()
    })
}

#[gpui_kit::test]
fn shows_what_mongodb_contains(cx: &mut TestAppContext) {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let Some(server) = tokio.block_on(mongo_container::server()) else {
        return;
    };
    tokio.block_on(create_shop(server, "shop"));
    let setup = Setup::new();
    let drivers: Vec<Arc<dyn timora_core::Driver>> = vec![Arc::new(SqlServer), Arc::new(MongoDb)];
    let ui = Ui::open(setup.connections_with(drivers, cx), cx);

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

    let shows = |label: &'static str| {
        move |window: &mut Window| {
            let rows = window.find_all_by_role(Role::TreeItem);
            rows.iter().any(|row| row.label() == Some(label))
        }
    };
    ui.click_row("server", cx);
    ui.wait_until("the databases", cx, shows("shop"));
    ui.open_tables("shop", cx);
    ui.wait_until("the counts", cx, shows("customers, ~2 documents"));
    ui.wait_until("the other", cx, shows("order lines, ~2,500 documents"));

    // A double click on a collection shows what is in it.
    let customers = row_center(&ui, "customers", cx);
    ui.with(cx, |window, cx| {
        for click_count in [1, 2] {
            let (button, modifiers) = (gpui_kit::MouseButton::Left, Default::default());
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                    button,
                    position: customers,
                    modifiers,
                    click_count,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                    button,
                    position: customers,
                    modifiers,
                    click_count,
                }),
                cx,
            );
        }
    });
    wait_for_status(&ui, "Completed · 2 documents · ", cx);
    assert_eq!(ui.label("choose-database", cx).unwrap(), "Database: shop");
    assert_eq!(ui.label("choose-kind", cx).unwrap(), "Type: MongoDB");
    assert_eq!(
        cells(&ui, cx),
        [
            "65f0c1a2b3c4d5e6f7a8b9c0",
            "Şule",
            "9223372036854775807",
            "2",
            "null",
            "{\"city\": \"İzmir\"}"
        ]
    );
    right_click(&ui, "9223372036854775807", cx);
    choose_item(&ui, "Copy as JSON", cx);
    assert_copied(&ui, "{\"$numberLong\": \"9223372036854775807\"}", cx);

    ui.click("show-json", cx);
    ui.wait_until("the JSON", cx, |window| {
        let editors = window.find_all_by_role(Role::MultilineTextInput);
        editors.iter().any(|editor| {
            let text = editor.value().unwrap_or_default();
            text.contains("\"$oid\": \"65f0c1a2b3c4d5e6f7a8b9c0\"")
        })
    });
    ui.click("show-table", cx);

    run(&ui, "db.customers.deleteMany({})", cx);
    wait_for_status(&ui, "Failed · ", cx);
    let shown = messages(&ui, cx).join("\n");
    assert!(
        shown.contains("line 1") && shown.contains("read"),
        "{shown}"
    );

    // The late field is only in a document that is not loaded.
    let sorted = "db.getCollection('order lines').find().sort({ _id: 1 })";
    run(&ui, sorted, cx);
    wait_for_status(&ui, "Completed · 1,000 documents · ", cx);
    assert_eq!(
        ui.label("result-limit", cx).as_deref(),
        Some("Only the first 1,000 documents are shown.")
    );
    let path = setup.folder.path().join("a.csv");
    ui.pick("export-result", "CSV…", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 2,500 documents to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 2_501);
    assert_eq!((lines[0], lines[1]), ("\u{feff}_id,late", "0,"));
    assert_eq!(lines[2_401], "2400,true");

    let path = setup.folder.path().join("a.json");
    ui.pick("export-result", "JSON…", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 2,500 documents to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\n{\"_id\": 2400, \"late\": true},\n"));

    // Cancelling reaches the server, and the tab can go on.
    let slow = "db.customers.find({ $expr: { $function: {\n\
        body: 'function() { sleep(60000); return true; }', args: [], lang: 'js' } } })";
    run(&ui, slow, cx);
    wait_for_status(&ui, "Running · 1 s", cx);
    ui.click("cancel-query", cx);
    wait_for_status(&ui, "Cancelled · ", cx);
    run(&ui, "db.customers.countDocuments({ name: null })", cx);
    wait_for_status(&ui, "Completed · ", cx);
    assert_eq!(cells(&ui, cx), ["1"]);
}

/// A tab is a query for the database it is connected to.
#[gpui_kit::test]
fn the_language_follows_the_connection(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    ui.click("add-connection", cx);
    ui.click(("connection-kind", 1usize), cx);
    // Nothing listens on the reserved port 1.
    ui.fill("connection-host", "127.0.0.1:1", cx);
    ui.fill("connection-name", "documents", cx);
    ui.click("save-connection", cx);
    let kind = |cx: &mut TestAppContext| ui.label("choose-kind", cx).unwrap();
    assert_eq!(kind(cx), "Type: SQL");

    ui.pick("choose-connection", "documents", cx);
    assert_eq!(kind(cx), "Type: MongoDB");
    wait_for_label(&ui, "query-notice", "Couldn’t reach the server", cx);
    ui.click("new-query", cx);
    assert_eq!(kind(cx), "Type: MongoDB", "a new tab takes it over");
    ui.pick("choose-connection", "server", cx);
    assert_eq!(kind(cx), "Type: SQL");
}

#[gpui_kit::test]
fn documents_are_edited(cx: &mut TestAppContext) {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let Some(server) = tokio.block_on(mongo_container::server()) else {
        return;
    };
    tokio.block_on(create_shop(server, "edited"));
    let setup = Setup::new();
    let ui = Ui::open(setup.connections_with(vec![Arc::new(MongoDb)], cx), cx);
    ui.click("add-connection", cx);
    ui.fill("connection-host", &server.host, cx);
    ui.fill("connection-port", &server.port.to_string(), cx);
    ui.fill("connection-user", &server.user, cx);
    ui.fill("connection-password", server.password.expose_secret(), cx);
    ui.fill("connection-name", "server", cx);
    ui.click("save-connection", cx);
    let shows = |label: &'static str| {
        move |window: &mut Window| {
            let rows = window.find_all_by_role(Role::TreeItem);
            rows.iter().any(|row| row.label() == Some(label))
        }
    };
    ui.click_row("server", cx);
    ui.wait_until("the databases", cx, shows("edited"));
    ui.open_tables("edited", cx);
    ui.wait_until("the counts", cx, shows("customers, ~2 documents"));
    let [saved] = setup.saved().try_into().unwrap();
    let menu = format!(
        "menu-{}/\"edited\"/Collections/None/\"customers\"",
        saved.id
    );
    ui.pick(gpui_kit::SharedString::from(menu), "Edit Data", cx);
    wait_for_label(&ui, "rows-summary", "2 documents", cx);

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
    wait_for_label(&ui, "rows-summary", "2 documents", cx);
    let shown = labels(&ui, Role::GridCell, cx);
    assert!(shown.contains(&"Ayşe".to_owned()), "{shown:?}");
}
