use super::*;

#[gpui_kit::test]
fn an_address_of_mysql_fills_the_form(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.click("add-connection", cx);
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
        "mysql://reader:p%40ss@db.example.com/shop?ssl-mode=DISABLED".into(),
    ));
    ui.click("paste-connection-string", cx);
    let note = ui.label("connection-string", cx).unwrap();
    assert!(note.contains("encryption"), "{note}");
    ui.click("save-connection", cx);

    assert!(!ui.form_is_open(cx));
    let [saved] = setup.saved().try_into().unwrap();
    assert_eq!(
        saved,
        SavedConnection {
            id: saved.id,
            name: "db.example.com".into(),
            kind: DatabaseKind::MySql,
            host: "db.example.com".into(),
            port: 3306,
            database: Some("shop".into()),
            user: "reader".into(),
            trust_server_certificate: false,
            mongodb: MongoDbSettings::default(),
        }
    );
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], "p@ss");
}
