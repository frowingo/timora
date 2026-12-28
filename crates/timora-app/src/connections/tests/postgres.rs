use gpui_kit::Entity;
use timora_core::LineState;
use timora_drivers::{MongoDb, PostgreSql, Sqlite};

use super::*;

fn open(setup: &Setup, cx: &mut TestAppContext) -> (Entity<Connections>, Ui) {
    let drivers: Vec<Arc<dyn Driver>> = vec![
        Arc::new(SqlServer),
        Arc::new(MongoDb),
        Arc::new(PostgreSql),
        Arc::new(Sqlite),
    ];
    let connections = setup.connections_with(drivers, cx);
    let ui = Ui::open(connections.clone(), cx);
    ui.click("add-connection", cx);
    (connections, ui)
}

#[gpui_kit::test]
fn an_address_of_postgresql_fills_the_form(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let (_, ui) = open(&setup, cx);
    let address = "postgresql://reader:p%40ss%2F1@shop.example.net:6543/sales?sslmode=require\
                   &options=x";
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(address.into()));

    ui.click("paste-connection-string", cx);

    let note = ui.label("connection-string", cx).unwrap();
    assert!(note.contains("Options") && !note.contains("p@ss"), "{note}");
    ui.click("save-connection", cx);
    let [saved] = setup.saved().try_into().unwrap();
    assert_eq!(
        saved,
        SavedConnection {
            id: saved.id,
            name: "shop.example.net".into(),
            kind: DatabaseKind::PostgreSql,
            host: "shop.example.net".into(),
            port: 6543,
            database: Some("sales".into()),
            user: "reader".into(),
            trust_server_certificate: false,
            mongodb: MongoDbSettings::default(),
        }
    );
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], "p@ss/1");
    let file = fs::read_to_string(setup.file()).unwrap();
    assert!(!file.contains("p@ss") && !file.contains("p%40ss"));
}

#[gpui_kit::test]
fn the_port_follows_the_database(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let (_, ui) = open(&setup, cx);
    ui.click(("connection-kind", 2usize), cx);
    let port = ui.with(cx, |window, _| {
        window.find("connection-port").value().map(str::to_owned)
    });
    assert_eq!(port.as_deref(), Some("5432"));
}

/// They have SQL, but not the same.
#[gpui_kit::test]
fn each_database_has_its_own_colours(cx: &mut TestAppContext) {
    let (connections, _) = open(&Setup::new(), cx);
    let after = |kind, cx: &mut TestAppContext| {
        let highlighter = connections
            .read_with(cx, |it, _| it.highlighter(kind, QueryLanguage::Sql))
            .unwrap();
        highlighter.after_line("DO $$ BEGIN", LineState::default())
    };
    // The text between the dollars goes on in the next line.
    assert_eq!(after(None, cx), LineState::default());
    for kind in [DatabaseKind::SqlServer, DatabaseKind::Sqlite] {
        assert_eq!(after(Some(kind), cx), LineState::default());
    }
    assert_ne!(
        after(Some(DatabaseKind::PostgreSql), cx),
        LineState::default()
    );
}
