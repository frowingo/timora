//! What the explorer shows below a database.

use timora_core::{Answer, DbObject, Driver as _, Folder, FolderParent};
use timora_drivers::MySql;

use super::{Database, RowCount, Table, container::server};

const SCRIPT: &str = "CREATE DATABASE `ob'jects`; USE `ob'jects`;
CREATE TABLE customer (id int PRIMARY KEY);
CREATE TABLE `order's` (
    id int AUTO_INCREMENT PRIMARY KEY,
    customer int NOT NULL,
    code varchar(20) NOT NULL DEFAULT 'x',
    price decimal(10, 2) DEFAULT 1.5,
    doubled int AS (customer * 2),
    at datetime NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT to_customer FOREIGN KEY (customer) REFERENCES customer (id),
    CONSTRAINT has_price CHECK (price > 0),
    UNIQUE one_code (code),
    KEY by_time (at, customer));
INSERT INTO customer VALUES (1), (2), (3);
CREATE VIEW recent AS SELECT id, at FROM `order's`;
CREATE TRIGGER on_order BEFORE INSERT ON `order's` FOR EACH ROW SET NEW.code = 'a';
CREATE PROCEDURE clean(days int, OUT total bigint) SET total = days;
CREATE FUNCTION twice(a int) RETURNS int DETERMINISTIC RETURN a * 2;
CREATE EVENT nightly ON SCHEDULE EVERY 1 DAY DISABLE DO SET @a = 1";

const DATABASE: &str = "ob'jects";

fn table(name: &str) -> Table {
    Table {
        schema: None,
        name: name.into(),
    }
}

async fn list(database: &mut Database, owner: Option<&str>, folder: Folder) -> Vec<String> {
    let request = database
        .session
        .list_objects(DATABASE, owner.map(table), folder);
    let objects = match database.finish(&request).await.result {
        Ok(Answer::Objects(objects)) => objects,
        other => panic!("{folder:?}: {other:?}"),
    };
    let described = objects.into_iter().map(|DbObject { name, detail, .. }| {
        let detail = Some(detail).filter(|detail| !detail.is_empty());
        detail.map_or(name.clone(), |detail| format!("{name}: {detail}"))
    });
    described.collect()
}

#[tokio::test]
async fn the_explorer_shows_what_is_in_a_database() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let made = database.run(SCRIPT).await;
    assert_eq!(made.result, Ok(Answer::QueryDone));

    let request = database.session.list_databases();
    match database.finish(&request).await.result {
        Ok(Answer::Databases(names)) => assert!(names.iter().any(|name| name == DATABASE)),
        other => panic!("{other:?}"),
    }
    let request = database.session.list_tables(DATABASE);
    match database.finish(&request).await.result {
        Ok(Answer::Tables(tables)) => assert_eq!(tables, ["customer", "order's"].map(table)),
        other => panic!("{other:?}"),
    }
    let request = database.session.estimate_row_counts(DATABASE);
    match database.finish(&request).await.result {
        Ok(Answer::RowCounts(counts)) => {
            let customers = counts.iter().find(|count| count.table.name == "customer");
            assert_eq!(customers.unwrap().rows, RowCount::Estimated(3));
        }
        other => panic!("{other:?}"),
    }

    for (owner, folder, expected) in [
        (None, Folder::Views, &["recent"][..]),
        (None, Folder::Procedures, &["clean"]),
        (None, Folder::Functions, &["twice: returns int"]),
        (None, Folder::Events, &["nightly: every 1 day, disabled"]),
        (
            Some("order's"),
            Folder::Columns,
            &[
                "id: int, not null, primary key",
                "customer: int, not null",
                "code: varchar(20), not null",
                "price: decimal(10,2), null",
                "doubled: int, null",
                "at: datetime, not null",
            ],
        ),
        (
            Some("order's"),
            Folder::Keys,
            &[
                "PRIMARY: primary key (id)",
                "one_code: unique (code)",
                "to_customer: foreign key (customer) to customer",
            ],
        ),
        (
            Some("order's"),
            Folder::Constraints,
            &["has_price: check (`price` > 0)"],
        ),
        (
            Some("order's"),
            Folder::Triggers,
            &["on_order: before insert"],
        ),
        (
            Some("order's"),
            Folder::Indexes,
            &[
                "PRIMARY: unique btree (id)",
                "by_time: btree (at, customer)",
                "one_code: unique btree (code)",
                "to_customer: btree (customer)",
            ],
        ),
        (
            Some("recent"),
            Folder::Columns,
            &["id: int, not null", "at: datetime, not null"],
        ),
        (
            Some("clean"),
            Folder::Parameters,
            &["days: int", "total: bigint, output"],
        ),
        (
            Some("twice"),
            Folder::Parameters,
            &["Returns: int", "a: int"],
        ),
    ] {
        assert_eq!(
            list(&mut database, owner, folder).await,
            expected,
            "{folder:?}"
        );
    }
    // Each folder that is offered can be listed.
    for folder in MySql.folders(FolderParent::Database) {
        for below in MySql.folders(FolderParent::ObjectIn(*folder)) {
            list(&mut database, Some("customer"), *below).await;
        }
    }

    let request = database.session.describe_table(DATABASE, table("order's"));
    let design = match database.finish(&request).await.result {
        Ok(Answer::Design(design)) => design,
        other => panic!("{other:?}"),
    };
    let columns = design.columns.iter().map(|column| {
        let default = column.default.as_deref().unwrap_or("-");
        (&*column.name, default, &*column.detail)
    });
    assert!(design.columns[0].primary_key && design.columns[3].nullable);
    assert_eq!(
        columns.collect::<Vec<_>>(),
        [
            ("id", "-", "auto_increment"),
            ("customer", "-", ""),
            ("code", "x", ""),
            ("price", "1.50", ""),
            ("doubled", "-", "Computed: (`customer` * 2)"),
            ("at", "CURRENT_TIMESTAMP", ""),
        ]
    );
    let request = database.session.describe_table(DATABASE, table("nothing"));
    assert!(database.finish(&request).await.result.is_err());
}
