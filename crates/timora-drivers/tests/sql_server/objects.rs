//! What the explorer shows below a database.

use timora_core::{Answer, DbObject, Driver as _, Folder, FolderParent, Table};
use timora_drivers::SqlServer;

use super::{Database, container::server};

const SCRIPT: &str = "CREATE DATABASE objects COLLATE Turkish_CI_AS
GO
USE objects
GO
CREATE SCHEMA sales
GO
CREATE TYPE dbo.Code FROM nvarchar(20) NOT NULL
CREATE TYPE dbo.Ids AS TABLE (id int)
CREATE SEQUENCE dbo.Numbers AS bigint
GO
CREATE TABLE sales.Customer (id int PRIMARY KEY, code dbo.Code)
CREATE TABLE sales.[Order's] (
    id int IDENTITY(5, 2) CONSTRAINT PK_Order PRIMARY KEY,
    customer int NOT NULL CONSTRAINT FK_Customer REFERENCES sales.Customer (id),
    code dbo.Code CONSTRAINT UQ_Code UNIQUE,
    note nvarchar(max),
    price decimal(10, 2) CONSTRAINT DF_Price DEFAULT 1.5 CONSTRAINT CK_Price CHECK (price > 0),
    doubled AS price * 2,
    at datetime2(3) NOT NULL)
CREATE INDEX IX_At ON sales.[Order's] (at, customer)
CREATE SYNONYM dbo.Clients FOR sales.Customer
GO
CREATE VIEW sales.Recent AS SELECT id, at FROM sales.[Order's]
GO
CREATE TRIGGER sales.OnOrder ON sales.[Order's] AFTER INSERT AS SET NOCOUNT ON
GO
CREATE TRIGGER OnTable ON DATABASE FOR CREATE_SEQUENCE AS SET NOCOUNT ON
GO
CREATE PROCEDURE dbo.Clean @days int, @count bigint OUTPUT AS SET @count = @days
GO
CREATE FUNCTION dbo.Twice (@number int) RETURNS int AS BEGIN RETURN @number * 2 END
GO
CREATE FUNCTION dbo.Orders (@from date) RETURNS TABLE AS RETURN SELECT 1 AS id
GO
CREATE USER reader WITHOUT LOGIN
CREATE ROLE clerks
CREATE PARTITION FUNCTION Years (int) AS RANGE LEFT FOR VALUES (2020, 2021)
CREATE PARTITION SCHEME YearPlace AS PARTITION Years ALL TO ([PRIMARY])
GO
USE master";

/// Every folder that lists objects at this place.
fn leaves(parent: FolderParent) -> Vec<Folder> {
    let folders = SqlServer.folders(parent).iter().copied();
    folders
        .flat_map(
            |folder| match SqlServer.folders(FolderParent::Folder(folder)) {
                [] => vec![folder],
                _ => leaves(FolderParent::Folder(folder)),
            },
        )
        .collect()
}

async fn list(
    database: &mut Database,
    owner: Option<(&str, &str)>,
    folder: Folder,
) -> Vec<DbObject> {
    let owner = owner.map(|(schema, name)| table(schema, name));
    let request = database.session.list_objects("objects", owner, folder);
    match database.finish(&request).await.result {
        Ok(Answer::Objects(objects)) => objects,
        other => panic!("{folder:?}: {other:?}"),
    }
}

fn table(schema: &str, name: &str) -> Table {
    Table {
        schema: Some(schema.into()),
        name: name.into(),
    }
}

/// `schema.name: detail`, without what is empty.
fn described(objects: &[DbObject]) -> Vec<String> {
    let described = objects.iter().map(|object| {
        let schema = object.schema.iter().map(|schema| format!("{schema}."));
        let detail = Some(&object.detail).filter(|detail| !detail.is_empty());
        let detail = detail.map(|detail| format!(": {detail}"));
        let parts = schema.chain([object.name.clone()]).chain(detail);
        parts.collect()
    });
    described.collect()
}

#[tokio::test]
async fn every_folder_lists_its_objects() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    let made = database.run(SCRIPT).await;
    assert_eq!(made.result, Ok(Answer::QueryDone), "{:?}", made.messages());

    // Also those with nothing in them must be a query that the server accepts.
    for folder in leaves(FolderParent::Database) {
        if !folder.has_tables() {
            list(&mut database, None, folder).await;
        }
    }
    for (folder, expected) in [
        (Folder::Views, "sales.Recent"),
        (Folder::Synonyms, "dbo.Clients: for [sales].[Customer]"),
        (Folder::Procedures, "dbo.Clean"),
        (Folder::ScalarFunctions, "dbo.Twice"),
        (Folder::TableFunctions, "dbo.Orders"),
        (Folder::DatabaseTriggers, "OnTable"),
        (Folder::DataTypes, "dbo.Code: nvarchar(20)"),
        (Folder::TableTypes, "dbo.Ids"),
        (Folder::Sequences, "dbo.Numbers: bigint"),
        (Folder::FileGroups, "PRIMARY: default"),
        (Folder::PartitionFunctions, "Years: 3 partitions"),
        (Folder::PartitionSchemes, "YearPlace: uses Years"),
    ] {
        let objects = list(&mut database, None, folder).await;
        assert_eq!(described(&objects), [expected], "{folder:?}");
    }
    for (folder, expected) in [
        (Folder::Users, "reader: sql user"),
        (Folder::DatabaseRoles, "clerks"),
        (Folder::Schemas, "sales: owned by dbo"),
    ] {
        let objects = described(&list(&mut database, None, folder).await);
        assert!(objects.contains(&expected.to_owned()), "{objects:?}");
    }

    let order = Some(("sales", "Order's"));
    for (owner, folder, expected) in [
        (
            order,
            Folder::Columns,
            &[
                "id: int, not null, primary key",
                "customer: int, not null",
                "code: Code, not null",
                "note: nvarchar(max), null",
                "price: decimal(10, 2), null",
                "doubled: decimal(12, 2), null",
                "at: datetime2(3), not null",
            ][..],
        ),
        (
            order,
            Folder::Keys,
            &[
                "PK_Order: primary key (id)",
                "UQ_Code: unique (code)",
                "FK_Customer: foreign key (customer) to sales.Customer",
            ],
        ),
        (
            order,
            Folder::Constraints,
            &[
                "CK_Price: check ([price]>(0))",
                "DF_Price: default ((1.5)) for price",
            ],
        ),
        (order, Folder::Triggers, &["OnOrder: after"]),
        (
            order,
            Folder::Indexes,
            &[
                "IX_At: nonclustered (at, customer)",
                "PK_Order: unique clustered (id)",
                "UQ_Code: unique nonclustered (code)",
            ],
        ),
        (order, Folder::Statistics, &["IX_At", "PK_Order", "UQ_Code"]),
        (
            Some(("sales", "Recent")),
            Folder::Columns,
            &["id: int, not null", "at: datetime2(3), not null"],
        ),
        (
            Some(("dbo", "Clean")),
            Folder::Parameters,
            &["@days: int", "@count: bigint, output"],
        ),
        (
            Some(("dbo", "Twice")),
            Folder::Parameters,
            &["Returns: int", "@number: int"],
        ),
    ] {
        let objects = list(&mut database, owner, folder).await;
        assert_eq!(described(&objects), expected, "{folder:?}");
    }

    let request = database
        .session
        .describe_table("objects", table("sales", "Order's"));
    let Ok(Answer::Design(design)) = database.finish(&request).await.result else {
        panic!("no design")
    };
    let columns = design.columns.iter().map(|column| {
        (
            column.name.as_str(),
            column.type_name.as_str(),
            column.primary_key,
            column.nullable,
            column.default.as_deref(),
            column.detail.as_str(),
        )
    });
    assert_eq!(
        columns.collect::<Vec<_>>(),
        [
            ("id", "int", true, false, None, "Identity (5, 2)"),
            ("customer", "int", false, false, None, ""),
            ("code", "Code", false, false, None, ""),
            ("note", "nvarchar(max)", false, true, None, ""),
            ("price", "decimal(10, 2)", false, true, Some("((1.5))"), ""),
            (
                "doubled",
                "decimal(12, 2)",
                false,
                true,
                None,
                "Computed: ([price]*(2))"
            ),
            ("at", "datetime2(3)", false, false, None, ""),
        ]
    );

    let request = database
        .session
        .describe_table("objects", table("sales", "gone"));
    let outcome = database.finish(&request).await;
    assert!(outcome.error().message.contains("not there any more"));
}
