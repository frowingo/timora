use gpui_kit::Entity;
use timora_drivers::CosmosDb;

use super::*;

fn open(setup: &Setup, cx: &mut TestAppContext) -> (Entity<Connections>, Ui) {
    let drivers: Vec<Arc<dyn Driver>> = vec![Arc::new(SqlServer), Arc::new(CosmosDb)];
    let connections = setup.connections_with(drivers, cx);
    let ui = Ui::open(connections.clone(), cx);
    ui.click("add-connection", cx);
    (connections, ui)
}

#[gpui_kit::test]
fn a_connection_string_of_an_account_fills_the_form(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let (_, ui) = open(&setup, cx);
    assert!(ui.has("connection-user", cx));
    let text = "AccountEndpoint=https://shop.documents.azure.com:443/;AccountKey=c2VjcmV0IQ==;";
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.into()));

    ui.click("paste-connection-string", cx);
    assert!(!ui.has("connection-user", cx), "a key has no user");
    ui.click("save-connection", cx);

    let [saved] = setup.saved().try_into().unwrap();
    assert_eq!(
        saved,
        SavedConnection {
            id: saved.id,
            name: "shop.documents.azure.com".into(),
            kind: DatabaseKind::CosmosDb,
            host: "shop.documents.azure.com".into(),
            port: 443,
            database: None,
            user: String::new(),
            trust_server_certificate: false,
            mongodb: MongoDbSettings::default(),
        }
    );
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], "c2VjcmV0IQ==");
    let file = fs::read_to_string(setup.file()).unwrap();
    assert!(!file.contains("c2VjcmV0"));
}

/// What was typed for another database is not shown any more, so it must not count.
#[gpui_kit::test]
fn an_account_needs_only_a_uri_and_a_key(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let (connections, ui) = open(&setup, cx);
    ui.fill("connection-user", "reader", cx);
    ui.click(("connection-kind", 1usize), cx);
    ui.fill(
        "connection-host",
        "https://Shop.documents.azure.com:443/",
        cx,
    );
    ui.click("save-connection", cx);
    assert!(ui.form_is_open(cx), "the key is missing");

    ui.fill("connection-password", "c2VjcmV0IQ==", cx);
    ui.click("save-connection", cx);
    assert!(!ui.form_is_open(cx));
    let [saved] = setup.saved().try_into().unwrap();
    assert_eq!(
        (&*saved.host, &*saved.user),
        ("shop.documents.azure.com", "")
    );
    assert!(saved.has_password());

    // Changing it keeps the key.
    ui.with(cx, |window, cx| {
        crate::connections::open_form(&connections, Some(saved.clone()), window, cx);
    });
    ui.fill("connection-name", "Shop", cx);
    ui.click("save-connection", cx);
    assert!(!ui.form_is_open(cx));
    assert_eq!(setup.saved()[0].name, "Shop");
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], "c2VjcmV0IQ==");
}
