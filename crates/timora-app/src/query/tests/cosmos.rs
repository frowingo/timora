//! The whole way to the emulator of Azure Cosmos DB.

use azure_data_cosmos::{
    AccountReference, CosmosClient, RoutingStrategy,
    models::{ContainerProperties, PartitionKeyDefinition},
    options::BinaryEncodingOptions,
};
use timora_core::ConnectionOptions;
use timora_drivers::CosmosDb;

use super::*;
use crate::testing::cosmos_container;

/// Two containers, and this many orders in one of them.
async fn create_shop(server: &ConnectionOptions, name: &str, orders: usize) {
    let account = AccountReference::with_authentication_key(
        format!("{}:{}/", server.host, server.port).parse().unwrap(),
        server.password.expose_secret().to_owned(),
    );
    let client = CosmosClient::builder()
        .with_binary_encoding_options(BinaryEncodingOptions::new().with_enabled(false))
        .build(account, RoutingStrategy::PreferredRegions(Vec::new()))
        .await
        .unwrap();
    client.create_database(name, None).await.unwrap();
    let database = client.database_client(name);
    for container in ["customers", "orders"] {
        let key = PartitionKeyDefinition::from("/id");
        let properties = ContainerProperties::new(container, key);
        database.create_container(properties, None).await.unwrap();
    }
    let container = database.container_client("orders", None).await.unwrap();
    for number in 0..orders {
        let id = number.to_string();
        let item = std::collections::BTreeMap::from([("id", &id)]);
        container
            .create_item(id.clone(), &id, &item, None)
            .await
            .unwrap();
    }
}

fn connect(server: &ConnectionOptions, setup: &Setup, cx: &mut TestAppContext) -> Ui {
    let ui = Ui::open(setup.connections_with(vec![Arc::new(CosmosDb)], cx), cx);
    ui.click("add-connection", cx);
    let host = format!("{}:{}", server.host, server.port);
    ui.fill("connection-host", &host, cx);
    ui.fill("connection-password", server.password.expose_secret(), cx);
    ui.fill("connection-name", "account", cx);
    ui.click("test-connection", cx);
    wait_for_label(&ui, "test-status", "Connected", cx);
    ui.click("save-connection", cx);
    ui
}

fn shows(ui: &Ui, label: &'static str, cx: &mut TestAppContext) {
    ui.wait_until(label, cx, |window| {
        let rows = window.find_all_by_role(Role::TreeItem);
        rows.iter().any(|row| row.label() == Some(label))
    });
}

#[gpui_kit::test]
fn shows_what_an_account_contains(cx: &mut TestAppContext) {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let Some(server) = tokio.block_on(cosmos_container::server()) else {
        return;
    };
    tokio.block_on(create_shop(server, "browsed", 3));
    let setup = Setup::new();
    let ui = connect(server, &setup, cx);
    ui.click_row("account", cx);
    shows(&ui, "browsed", cx);
    ui.open_tables("browsed", cx);
    shows(&ui, "orders", cx);

    let [saved] = setup.saved().try_into().unwrap();
    let menu = format!("menu-{}/\"browsed\"/Containers/None/\"orders\"", saved.id);
    let menu = gpui_kit::SharedString::from(menu);
    ui.with(cx, |window, cx| window.click(menu.clone(), cx));
    let items = labels(&ui, Role::MenuItem, cx);
    assert!(!items.contains(&"Edit Data".to_owned()), "{items:?}");
    choose_item(&ui, "Show Documents", cx);

    let status = wait_for_status(&ui, "Completed · 3 documents · ", cx);
    assert!(status.ends_with(" RUs"), "{status}");
    let container = |cx: &mut TestAppContext| ui.label("choose-container", cx).unwrap();
    assert_eq!(container(cx), "Container: orders");
    show(&ui, "Messages", cx);
    let found = messages(&ui, cx);
    assert!(found[0].starts_with("This query used "), "{found:?}");

    let database = ui.label("choose-database", cx);
    assert_eq!(database.unwrap(), "Database: browsed");
}

#[gpui_kit::test]
fn a_query_needs_a_container(cx: &mut TestAppContext) {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let Some(server) = tokio.block_on(cosmos_container::server()) else {
        return;
    };
    tokio.block_on(create_shop(server, "chosen", 1));
    let setup = Setup::new();
    let ui = connect(server, &setup, cx);
    ui.click("start-query", cx);
    ui.pick("choose-connection", "account", cx);
    let container = |cx: &mut TestAppContext| ui.label("choose-container", cx).unwrap();
    assert_eq!(container(cx), "Container: Choose container");

    write(&ui, "SELECT VALUE COUNT(1) FROM c", cx);
    ui.click("run-query", cx);
    let hint = "Choose a container to run this query on.";
    wait_for_label(&ui, "query-notice", hint, cx);

    choose_when_listed(&ui, "choose-database", "chosen", cx);
    choose_when_listed(&ui, "choose-container", "orders", cx);
    assert_eq!(container(cx), "Container: orders");
    ui.click("run-query", cx);
    wait_for_status(&ui, "Completed · 1 row · ", cx);
    assert_eq!(cells(&ui, cx), ["1"]);

    choose_when_listed(&ui, "choose-container", "customers", cx);
    ui.click("run-query", cx);
    ui.wait_until("the other count", cx, |window| {
        let cells = window.find_all_by_role(Role::GridCell);
        cells.iter().any(|cell| cell.label() == Some("0"))
    });
}

/// The rest of the items costs money, so the user decides.
#[gpui_kit::test]
fn exporting_everything_says_that_it_costs_something(cx: &mut TestAppContext) {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let Some(server) = tokio.block_on(cosmos_container::server()) else {
        return;
    };
    tokio.block_on(create_shop(server, "exported", 1_050));
    let setup = Setup::new();
    let ui = connect(server, &setup, cx);
    ui.click("start-query", cx);
    ui.pick("choose-connection", "account", cx);
    choose_when_listed(&ui, "choose-database", "exported", cx);
    choose_when_listed(&ui, "choose-container", "orders", cx);
    write(&ui, "SELECT * FROM c", cx);
    ui.click("run-query", cx);
    wait_for_status(&ui, "Completed · 1,000 documents · ", cx);

    ui.pick("export-result", "CSV…", cx);
    let (title, text) = ui.question(cx).unwrap();
    assert_eq!(title, "Run the query again?");
    assert!(
        text.contains("Azure Cosmos DB charges") && text.contains(" RUs"),
        "{text}"
    );
    ui.answer("Run Again", cx);
    let path = setup.folder.path().join("orders.csv");
    choose_path(&ui, Some(path.clone()), cx);
    let start = format!(
        "Exported 1,050 documents to {}. Reading them used ",
        path.display()
    );
    ui.wait_until("the export", cx, |window| {
        let notice = window.try_find("export-notice");
        notice.is_some_and(|notice| notice.label().unwrap_or_default().starts_with(&start))
    });
    let file = std::fs::read_to_string(path).unwrap();
    assert_eq!(file.lines().count(), 1_051);
}

fn write(ui: &Ui, text: &str, cx: &mut TestAppContext) {
    ui.with(cx, |window, cx| {
        let editor = window.find_all_by_role(Role::MultilineTextInput);
        let center = editor.first().expect("an editor").bounds().center();
        click_at(center, window, cx);
        window.press("secondary-a", cx);
        window.input(text, cx);
    });
}

/// Opens the menu again until the server has answered.
fn choose_when_listed(ui: &Ui, menu: &'static str, item: &str, cx: &mut TestAppContext) {
    let started = std::time::Instant::now();
    loop {
        ui.with(cx, |window, cx| window.click(menu, cx));
        if labels(ui, Role::MenuItem, cx).contains(&item.to_owned()) {
            choose_item(ui, item, cx);
            return;
        }
        ui.escape(cx);
        assert!(started.elapsed().as_secs() < 20, "no {item} in {menu}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
