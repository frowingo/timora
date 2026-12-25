use super::*;

const ADDRESS: &str = "mongodb+srv://reader:p%40ss%2F1@shop.example.net/sales?retryWrites=true&authSource=admin&proxyHost=x";

fn paste(ui: &Ui, text: &str, cx: &mut TestAppContext) {
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.into()));
    ui.click("paste-connection-string", cx);
}

fn value(ui: &Ui, id: &'static str, cx: &mut TestAppContext) -> String {
    ui.with(cx, |window, _| {
        window.find(id).value().unwrap_or_default().to_owned()
    })
}

#[gpui_kit::test]
fn an_address_of_mongodb_fills_the_form(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.click("add-connection", cx);
    assert!(!ui.has("connection-srv", cx), "SQL Server has no DNS names");

    paste(&ui, ADDRESS, cx);

    assert!(!ui.has("connection-port", cx), "DNS knows the ports");
    assert_eq!(value(&ui, "connection-host", cx), "shop.example.net");
    let note = ui.label("connection-string", cx).unwrap();
    assert!(note.contains("proxy") && !note.contains("p@ss"), "{note}");
    ui.click("save-connection", cx);

    assert!(!ui.form_is_open(cx));
    let [saved] = setup.saved().try_into().unwrap();
    assert_eq!(
        saved,
        SavedConnection {
            id: saved.id,
            name: "shop.example.net".into(),
            kind: DatabaseKind::MongoDb,
            host: "shop.example.net".into(),
            port: 27017,
            database: Some("sales".into()),
            user: "reader".into(),
            trust_server_certificate: false,
            mongodb: MongoDbSettings {
                srv: true,
                tls: true,
                options: "authSource=admin".into(),
            },
        }
    );
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], "p@ss/1");
    let file = fs::read_to_string(setup.file()).unwrap();
    assert!(!file.contains("p@ss") && !file.contains("p%40ss"));
}

/// An address that is typed letter by letter must not be taken before its end.
#[gpui_kit::test]
fn a_typed_address_is_read_when_it_is_complete(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.click("add-connection", cx);
    ui.click("connection-host", cx);
    for letter in "mongodb://reader:secret@db.example.com:27018".chars() {
        ui.with(cx, |window, cx| window.input(&letter.to_string(), cx));
    }
    assert!(!ui.has("connection-srv", cx));

    ui.click("save-connection", cx);

    let [saved] = setup.saved().try_into().unwrap();
    let place = (saved.kind, saved.host.as_str(), saved.port);
    assert_eq!(place, (DatabaseKind::MongoDb, "db.example.com", 27018));
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], "secret");
}

#[gpui_kit::test]
fn a_server_without_sign_in_needs_no_keychain(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    setup.passwords.refuse.set(true);
    ui.click("add-connection", cx);
    ui.click(("connection-kind", 1usize), cx);
    assert_eq!(value(&ui, "connection-port", cx), "27017");
    ui.fill("connection-host", "one:27018,two:27019", cx);

    // One without the other cannot work.
    ui.fill("connection-password", PASSWORD, cx);
    ui.click("save-connection", cx);
    assert!(ui.form_is_open(cx));
    ui.fill("connection-password", "", cx);
    ui.with(cx, |window, cx| window.press("backspace", cx));
    ui.fill("connection-options", "replicaset=shop&nonsense=1", cx);
    ui.click("save-connection", cx);
    assert!(ui.form_is_open(cx), "an unknown option is not ignored");
    ui.fill("connection-options", "replicaSet=shop", cx);
    ui.click("save-connection", cx);

    assert!(!ui.form_is_open(cx));
    let [saved] = setup.saved().try_into().unwrap();
    assert_eq!(saved.place(), "one:27018,two:27019");
    assert_eq!(saved.user, "");
    ui.choose(&saved, "Delete…", cx);
    ui.answer("Delete", cx);
    assert!(setup.saved().is_empty());
    assert_eq!(setup.passwords.reads.get(), 0);
}

#[gpui_kit::test]
fn the_password_goes_with_the_user(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.click("add-connection", cx);
    paste(&ui, "mongodb://reader:secret@db.example.com", cx);
    ui.click("save-connection", cx);
    let [saved] = setup.saved().try_into().unwrap();

    ui.choose(&saved, "Edit…", cx);
    assert!(!ui.has("connection-kinds", cx), "it stays MongoDB");
    paste(&ui, "Server=other;User Id=sa;Password=secret", cx);
    let refused = ui.label("connection-string", cx).unwrap();
    assert!(refused.contains("SQL Server") && !refused.contains("secret"));
    assert_eq!(value(&ui, "connection-host", cx), "db.example.com");

    ui.with(cx, |window, cx| {
        window.click("connection-user", cx);
        window.press("secondary-a", cx);
        window.press("backspace", cx);
    });
    setup.passwords.refuse.set(true);
    ui.click("save-connection", cx);
    assert!(ui.form_is_open(cx));
    assert_eq!(
        setup.saved(),
        std::slice::from_ref(&saved),
        "nothing has changed"
    );
    setup.passwords.refuse.set(false);
    ui.click("save-connection", cx);

    assert!(!ui.form_is_open(cx));
    assert_eq!(setup.saved()[0].user, "");
    assert!(setup.passwords.saved.borrow().is_empty());

    // With a user it needs a password again.
    ui.choose(&saved, "Edit…", cx);
    ui.fill("connection-user", "reader", cx);
    ui.click("save-connection", cx);
    assert!(ui.form_is_open(cx));
}
