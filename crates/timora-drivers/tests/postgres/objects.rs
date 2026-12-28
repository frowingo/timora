//! What the explorer and the design of a table show.

use timora_core::{
    Answer, ColumnDesign, DbObject, Driver as _, ErrorKind, Folder, FolderParent, RowCount, Table,
};
use timora_drivers::PostgreSql;

use super::{Database, container::server, table};

const SCRIPT: &str = "
    CREATE SCHEMA \"it's\";
    CREATE TYPE mood AS ENUM ('sad', 'ok');
    CREATE DOMAIN email AS varchar(50) CHECK (value LIKE '%@%');
    CREATE TYPE pair AS (a int, b text);
    CREATE TABLE customers (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
        name varchar(20) NOT NULL DEFAULT 'x', address email, UNIQUE (name));
    CREATE TABLE \"it's\".\"Order Lines\" (
        order_id int, line int, customer int REFERENCES customers, price numeric(10, 2),
        total numeric GENERATED ALWAYS AS (price * 2) STORED,
        PRIMARY KEY (order_id, line), CONSTRAINT positive CHECK (price > 0));
    CREATE INDEX by_name ON customers (lower(name)) WHERE id > 5;
    CREATE TABLE parts (id int, day date) PARTITION BY RANGE (day);
    CREATE TABLE parts_2024 PARTITION OF parts FOR VALUES FROM ('2024-01-01') TO ('2025-01-01');
    CREATE VIEW names AS SELECT name FROM customers;
    CREATE MATERIALIZED VIEW counted AS SELECT count(*) AS n FROM customers;
    CREATE SEQUENCE numbers AS smallint;
    CREATE FUNCTION twice(n int) RETURNS int LANGUAGE sql AS 'SELECT n * 2';
    CREATE FUNCTION twice(t text) RETURNS text LANGUAGE sql BEGIN ATOMIC SELECT t || t; END;
    CREATE PROCEDURE clean() LANGUAGE sql AS 'SELECT 1';
    CREATE FUNCTION watch() RETURNS trigger LANGUAGE plpgsql AS $$BEGIN RETURN new; END$$;
    CREATE TRIGGER on_customers BEFORE UPDATE ON customers FOR EACH ROW EXECUTE FUNCTION watch();
    CREATE EXTENSION citext;
    INSERT INTO customers (name) SELECT 'n' || n FROM generate_series(1, 1234) n;
    ANALYZE customers; ANALYZE \"it's\".\"Order Lines\"";

async fn list(database: &mut Database, owner: Option<Table>, folder: Folder) -> Vec<String> {
    let request = database.session.list_objects("things", owner, folder);
    let Ok(Answer::Objects(objects)) = database.finish(&request).await.result else {
        panic!("{folder:?} cannot be listed")
    };
    let objects = objects.into_iter().map(|object| {
        let DbObject {
            schema,
            name,
            detail,
        } = object;
        let schema = schema
            .map(|schema| format!("{schema}."))
            .unwrap_or_default();
        format!("{schema}{name}: {detail}")
    });
    objects.collect()
}

/// Every folder that has no others below it.
fn leaves(parent: FolderParent) -> Vec<Folder> {
    let folders = PostgreSql.folders(parent).iter();
    let folders = folders.flat_map(|folder| {
        let below = leaves(FolderParent::Folder(*folder));
        if below.is_empty() {
            vec![*folder]
        } else {
            below
        }
    });
    folders.collect()
}

#[tokio::test]
async fn shows_what_a_database_contains() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database.rows("CREATE DATABASE things").await;
    let mut options = server.clone();
    options.database = Some("things".into());
    let mut database = Database::open(&options).await.unwrap();
    database.rows(SCRIPT).await;

    let request = database.session.list_tables("things");
    let lines = table("it's", "Order Lines");
    let customers = table("public", "customers");
    assert_eq!(
        database.finish(&request).await.result,
        Ok(Answer::Tables(vec![
            lines.clone(),
            customers.clone(),
            table("public", "parts"),
            table("public", "parts_2024"),
        ]))
    );
    let request = database.session.estimate_row_counts("things");
    let Ok(Answer::RowCounts(counts)) = database.finish(&request).await.result else {
        panic!("no counts")
    };
    let counts: Vec<_> = counts.into_iter().map(|it| (it.table, it.rows)).collect();
    // The others were never analysed.
    assert_eq!(
        counts,
        [
            (lines.clone(), RowCount::Estimated(0)),
            (customers.clone(), RowCount::Estimated(1234)),
        ]
    );

    for (folder, expected) in [
        (Folder::Views, vec!["public.names: "]),
        (Folder::MaterializedViews, vec!["public.counted: "]),
        (
            Folder::Sequences,
            vec![
                "public.customers_id_seq: integer",
                "public.numbers: smallint",
            ],
        ),
        (
            Folder::Functions,
            vec![
                "public.twice(n integer): returns integer",
                "public.twice(t text): returns text",
                "public.watch(): returns trigger",
            ],
        ),
        (Folder::Procedures, vec!["public.clean(): "]),
        (
            Folder::Types,
            vec![
                "public.email: domain, character varying(50)",
                "public.mood: enum (sad, ok)",
                "public.pair: composite",
            ],
        ),
        (
            Folder::Schemas,
            vec![
                "it's: owned by postgres",
                "public: owned by pg_database_owner",
            ],
        ),
    ] {
        assert_eq!(
            list(&mut database, None, folder).await,
            expected,
            "{folder:?}"
        );
    }
    let extensions = list(&mut database, None, Folder::Extensions).await;
    assert!(extensions[0].starts_with("citext: version "));
    let roles = list(&mut database, None, Folder::Roles).await;
    assert!(roles.contains(&"postgres: can sign in, superuser".into()));

    for (owner, folder, expected) in [
        (
            &lines,
            Folder::Columns,
            vec![
                "order_id: integer, not null, primary key",
                "line: integer, not null, primary key",
                "customer: integer, null",
                "price: numeric(10,2), null",
                "total: numeric, null",
            ],
        ),
        (
            &lines,
            Folder::Keys,
            vec![
                "Order Lines_pkey: PRIMARY KEY (order_id, line)",
                "Order Lines_customer_fkey: FOREIGN KEY (customer) REFERENCES customers(id)",
            ],
        ),
        (
            &lines,
            Folder::Constraints,
            vec!["positive: CHECK (price > 0::numeric)"],
        ),
        (
            &customers,
            Folder::Indexes,
            vec![
                "by_name: btree (lower(name::text)) where id > 5",
                "customers_name_key: unique btree (name)",
                "customers_pkey: unique btree (id)",
            ],
        ),
        (&customers, Folder::Triggers, vec!["on_customers: before"]),
    ] {
        let found = list(&mut database, Some(owner.clone()), folder).await;
        assert_eq!(found, expected, "{folder:?}");
    }

    // No folder of the explorer may end in an error.
    for folder in leaves(FolderParent::Database) {
        if !folder.has_tables() {
            list(&mut database, None, folder).await;
        }
        for below in leaves(FolderParent::ObjectIn(folder)) {
            list(&mut database, Some(lines.clone()), below).await;
        }
    }

    let request = database.session.describe_table("things", lines);
    let Ok(Answer::Design(design)) = database.finish(&request).await.result else {
        panic!("no design")
    };
    let column = |name: &str, type_name: &str, primary_key, detail: &str| ColumnDesign {
        name: name.into(),
        type_name: type_name.into(),
        primary_key,
        nullable: !primary_key,
        default: None,
        detail: detail.into(),
    };
    let generated = "Generated: (price * (2)::numeric)";
    assert_eq!(
        design.columns,
        [
            column("order_id", "integer", true, ""),
            column("line", "integer", true, ""),
            column("customer", "integer", false, ""),
            column("price", "numeric(10,2)", false, ""),
            column("total", "numeric", false, generated),
        ]
    );
    let request = database.session.describe_table("things", customers.clone());
    let Ok(Answer::Design(design)) = database.finish(&request).await.result else {
        panic!("no design")
    };
    assert_eq!(design.columns[0].detail, "Identity, always");
    let default = design.columns[1].default.as_deref();
    assert_eq!(default, Some("'x'::character varying"));

    let request = database
        .session
        .describe_table("things", table("public", "missing"));
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Server);
    let request = database.session.list_tables("postgres");
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Unsupported);

    // The query of a double click.
    let query = PostgreSql.browse(&customers).unwrap();
    assert_eq!(database.rows(&query).await.len(), 100);
    assert!(PostgreSql.only_reads(&query));
}
