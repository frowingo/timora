//! What the explorer shows.

use timora_core::{Answer, ErrorKind, Folder, Table};

use super::Database;

const SCRIPT: &str = "
CREATE TABLE \"customer's\" (id INTEGER PRIMARY KEY, code TEXT NOT NULL UNIQUE);
CREATE TABLE orders (
    region TEXT, number INT,
    customer INTEGER NOT NULL DEFAULT 5 REFERENCES \"customer's\" (id),
    price DECIMAL(10, 2), doubled GENERATED ALWAYS AS (price * 2),
    PRIMARY KEY (region, number)) WITHOUT ROWID;
CREATE INDEX by_price ON orders (price, price + 1) WHERE price > 0;
CREATE VIEW Recent AS SELECT number, price FROM orders;
CREATE TRIGGER on_order AFTER INSERT ON orders BEGIN SELECT 1; END;
CREATE VIRTUAL TABLE notes USING fts5(body);
CREATE TABLE counted (id INTEGER PRIMARY KEY AUTOINCREMENT)";

fn table(name: &str) -> Table {
    Table {
        schema: None,
        name: name.into(),
    }
}

#[tokio::test]
async fn the_explorer_sees_what_a_file_contains() {
    let mut database = Database::with(SCRIPT).await;
    let request = database.session.list_databases();
    let databases = database.finish(&request).await.result;
    assert_eq!(databases, Ok(Answer::Databases(vec!["main".into()])));

    // Without the tables that SQLite and the full-text index keep for themselves.
    let request = database.session.list_tables("main");
    let tables = ["counted", "customer's", "notes", "orders"].map(table);
    assert_eq!(
        database.finish(&request).await.result,
        Ok(Answer::Tables(tables.into()))
    );

    for (owner, folder, expected) in [
        (None, Folder::Views, &["Recent: "][..]),
        (
            Some("orders"),
            Folder::Columns,
            &[
                "region: TEXT, not null, primary key",
                "number: INT, not null, primary key",
                "customer: INTEGER, not null",
                "price: DECIMAL(10, 2), null",
                "doubled: null",
            ],
        ),
        (
            Some("customer's"),
            Folder::Columns,
            &["id: INTEGER, not null, primary key", "code: TEXT, not null"],
        ),
        (
            Some("orders"),
            Folder::Keys,
            &[
                "region, number: primary key",
                "customer: foreign key to customer's (id)",
            ],
        ),
        (
            Some("customer's"),
            Folder::Keys,
            &["id: primary key", "code: unique"],
        ),
        (Some("notes"), Folder::Keys, &[]),
        (Some("orders"), Folder::Triggers, &["on_order: "]),
        (
            Some("orders"),
            Folder::Indexes,
            &[
                "by_price: (price, expression), partial",
                "sqlite_autoindex_orders_1: unique (region, number)",
            ],
        ),
        (
            Some("Recent"),
            Folder::Columns,
            &["number: INT, null", "price: DECIMAL(10, 2), null"],
        ),
    ] {
        let request = database
            .session
            .list_objects("main", owner.map(table), folder);
        let Ok(Answer::Objects(objects)) = database.finish(&request).await.result else {
            panic!("{owner:?} {folder:?}")
        };
        let found = objects
            .iter()
            .map(|object| format!("{}: {}", object.name, object.detail));
        assert_eq!(found.collect::<Vec<_>>(), expected, "{owner:?} {folder:?}");
    }

    let request = database.session.describe_table("main", table("orders"));
    let Ok(Answer::Design(design)) = database.finish(&request).await.result else {
        panic!("no design")
    };
    let [_, _, customer, _, doubled] = design.columns.as_slice() else {
        panic!("{design:?}")
    };
    assert_eq!(customer.default.as_deref(), Some("5"));
    assert_eq!(doubled.detail, "Generated");
    let request = database.session.describe_table("main", table("gone"));
    let outcome = database.finish(&request).await;
    assert!(outcome.error().message.contains("not there any more"));

    // An attached file belongs to the session, and cannot be the current one.
    let request = database.session.use_database("other");
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Unsupported);
}
