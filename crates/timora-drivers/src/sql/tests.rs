use timora_core::{Driver, Names, Table};

use crate::{CosmosDb, MySql, PostgreSql, SqlServer, Sqlite};

const ALL: [&dyn Driver; 4] = [&SqlServer, &PostgreSql, &MySql, &Sqlite];

fn found(driver: &dyn Driver, query: &str) -> Vec<String> {
    let found = driver.unconditional(query).into_iter();
    found
        .map(|one| {
            let verb = if one.deletes { "delete" } else { "update" };
            format!("{verb} {} {}", one.table, one.line)
        })
        .collect()
}

#[test]
fn finds_changes_without_a_condition() {
    for (query, expected) in [
        ("DELETE FROM orders", vec!["delete orders 1"]),
        (
            "delete from a; \n update b set c = 1;",
            vec!["delete a 1", "update b 2"],
        ),
        ("DELETE FROM orders WHERE id = 1", vec![]),
        (
            "UPDATE a SET b = CASE WHEN c THEN 1 ELSE 2 END WHERE d = 1",
            vec![],
        ),
        (
            "UPDATE a SET b = CASE WHEN c THEN 1 ELSE 2 END",
            vec!["update a 1"],
        ),
        // Only the condition of the statement itself counts.
        ("DELETE FROM a -- WHERE id = 1", vec!["delete a 1"]),
        ("DELETE FROM a /* WHERE id = 1 */", vec!["delete a 1"]),
        ("UPDATE a SET b = ' WHERE '", vec!["update a 1"]),
        (
            "UPDATE a SET b = (SELECT c FROM d WHERE e = 1)",
            vec!["update a 1"],
        ),
        (
            "DELETE FROM a; SELECT 1 FROM b WHERE c = 1",
            vec!["delete a 1"],
        ),
        (
            "SELECT 1 FROM b WHERE c = 1;\n\nDELETE FROM s.a",
            vec!["delete s.a 3"],
        ),
        (
            "WITH x AS (SELECT 1 WHERE 1 = 1) DELETE FROM a",
            vec!["delete a 1"],
        ),
        // None of these changes rows now.
        ("SELECT 'DELETE FROM a'; -- DELETE FROM a", vec![]),
        (
            "CREATE TABLE a (b int REFERENCES c (d) ON DELETE CASCADE ON UPDATE CASCADE)",
            vec![],
        ),
        (
            "GRANT SELECT, UPDATE, DELETE ON a TO b; REVOKE DELETE ON a FROM b",
            vec![],
        ),
        ("SELECT a.delete, a.update FROM a", vec![]),
        (
            "CREATE TRIGGER t AFTER DELETE ON a BEGIN DELETE FROM b; UPDATE c SET d = 1; END",
            vec![],
        ),
        ("TRUNCATE TABLE a", vec![]),
    ] {
        for driver in ALL {
            assert_eq!(
                found(driver, query),
                expected,
                "{:?}: {query}",
                driver.kind()
            );
        }
    }
}

#[test]
fn finds_what_only_one_database_has() {
    let cases: &[(&dyn Driver, &str, &[&str])] = &[
        (
            &SqlServer,
            "DELETE a SELECT 1 FROM b WHERE c = 1",
            &["delete a 1"],
        ),
        (
            &SqlServer,
            "DELETE TOP (10) FROM [my table]\nGO\nUPDATE a SET b = 1",
            &["delete [my table] 1", "update a 3"],
        ),
        (
            &SqlServer,
            "UPDATE a SET b = 1 SET NOCOUNT ON SELECT 1 WHERE 1 = 1",
            &["update a 1"],
        ),
        (&SqlServer, "DELETE FROM a WITH (TABLOCK) WHERE b = 1", &[]),
        (
            &SqlServer,
            "DELETE a FROM a JOIN b ON a.c = b.c WHERE b.d = 1",
            &[],
        ),
        (&SqlServer, "DELETE FROM a WHERE CURRENT OF c", &[]),
        (
            &SqlServer,
            "IF @a = 1 DELETE FROM b ELSE UPDATE c SET d = 1",
            &["delete b 1", "update c 1"],
        ),
        (&SqlServer, "UPDATE STATISTICS a; EXEC p @delete = 1", &[]),
        (
            &SqlServer,
            "CREATE PROC p AS DELETE FROM a; DELETE FROM b\nGO\nDELETE FROM c",
            &["delete c 3"],
        ),
        (
            &SqlServer,
            "MERGE a USING b ON a.c = b.c WHEN MATCHED THEN UPDATE SET d = 1 \
             WHEN NOT MATCHED BY SOURCE THEN DELETE;",
            &[],
        ),
        (
            &PostgreSql,
            "WITH x AS (DELETE FROM a RETURNING *) SELECT * FROM x WHERE b = 1",
            &["delete a 1"],
        ),
        (
            &PostgreSql,
            "INSERT INTO a VALUES (1) ON CONFLICT (b) DO UPDATE SET c = 1",
            &[],
        ),
        (
            &PostgreSql,
            "SELECT 1 FROM a FOR UPDATE; SELECT 1 FROM a FOR NO KEY UPDATE",
            &[],
        ),
        (
            &PostgreSql,
            "CREATE FUNCTION f() RETURNS void AS $$ DELETE FROM a; $$ LANGUAGE sql; DELETE FROM b",
            &["delete b 1"],
        ),
        (
            &PostgreSql,
            "EXPLAIN DELETE FROM a; EXPLAIN ANALYZE DELETE FROM b",
            &["delete b 1"],
        ),
        (
            &MySql,
            "INSERT INTO a VALUES (1) ON DUPLICATE KEY UPDATE b = 1",
            &[],
        ),
        (&MySql, "UPDATE a SET b = 1 LIMIT 5", &["update a 1"]),
        (
            &MySql,
            "DELIMITER $$\nCREATE PROCEDURE p() BEGIN DELETE FROM a; END$$\nDELETE FROM b$$",
            &["delete b 3"],
        ),
        (&Sqlite, "UPDATE OR IGNORE a SET b = 1", &["update a 1"]),
    ];
    for (driver, query, expected) in cases {
        assert_eq!(found(*driver, query), *expected, "{query}");
    }
}

#[test]
fn lays_out_what_reads_and_changes_rows() {
    for (query, expected) in [
        (
            "select id,name from orders where id=1 order by name",
            "SELECT id, name\nFROM orders\nWHERE id = 1\nORDER BY name",
        ),
        (
            "select o.id, o.customer_name, o.created_at, o.total_amount, o.currency from orders o \
             left join customers c on c.id=o.customer_id and c.active=1 where o.total>100 and \
             (o.state='open' or o.state='new') and o.created between '2026-01-01' and '2026-02-01'",
            "SELECT\n    o.id,\n    o.customer_name,\n    o.created_at,\n    o.total_amount,\n    \
             o.currency\nFROM orders o\n    LEFT JOIN customers c ON c.id = o.customer_id AND \
             c.active = 1\nWHERE o.total > 100\n    AND (o.state = 'open' OR o.state = 'new')\n    \
             AND o.created between '2026-01-01' AND '2026-02-01'",
        ),
        (
            "with x as (select 1 a), y as (select 2 b) select * from x union all select * from y",
            "WITH x AS (\n    SELECT 1 a\n),\ny AS (\n    SELECT 2 b\n)\nSELECT *\nFROM x\nUNION ALL\n\
             SELECT *\nFROM y",
        ),
        (
            "  insert into a(b,c) values(1,'x  y');update a set b=2,c=null where b in(1,-2)",
            "  INSERT INTO a(b, c)\n  VALUES (1, 'x  y');\n  UPDATE a\n  SET b = 2, c = NULL\n  \
             WHERE b IN (1, -2)",
        ),
        (
            "delete from a -- old\nwhere b=(select max(b) from c) -- the end\n;",
            "DELETE FROM a -- old\nWHERE b = (\n    SELECT max(b)\n    FROM c\n) -- the end\n;",
        ),
        // What it does not know stays as it is.
        ("create table  a (b   int)", "create table  a (b   int)"),
    ] {
        for driver in ALL {
            let text = driver.format(query);
            let expected = expected.replace("between", "BETWEEN");
            let kind = driver.kind();
            assert_eq!(text.as_deref(), Some(&*expected), "{kind:?}");
            // Once more changes nothing.
            assert_eq!(
                driver.format(&expected).as_ref(),
                Some(&expected),
                "{kind:?}: {expected}"
            );
        }
    }
}

#[test]
fn a_layout_keeps_what_the_server_reads() {
    let cases: &[(&dyn Driver, &str, &str)] = &[
        (
            &SqlServer,
            "declare @a int=1\nselect [order],@a from t with(nolock) select 2\nGO\nselect 3",
            "declare @a int=1\nSELECT [order], @a\nFROM t WITH(nolock)\nSELECT 2\nGO\nSELECT 3",
        ),
        (
            &PostgreSql,
            "select a::text,b->>'x',-1,$1 from t where c @> '{}' and d=any($2)",
            "SELECT a::text, b->>'x', -1, $1\nFROM t\nWHERE c @> '{}' AND d = any($2)",
        ),
        // These are names.
        (
            &PostgreSql,
            "select a.order,1 as end from a",
            "SELECT a.order, 1 AS end\nFROM a",
        ),
        (
            &CosmosDb,
            "select value {\"a\": c.order,'b':[1,2]} from c where c.type='it\\'s' and c.n>1 offset 0 limit 5",
            "SELECT value {\"a\": c.order, 'b':[1, 2]}\nFROM c\nWHERE c.type = 'it\\'s' AND c.n > 1\n\
             offset 0 LIMIT 5",
        ),
        (&PostgreSql, "select 'a'\n'b'", "SELECT 'a'\n'b'"),
        (
            &PostgreSql,
            "create function f() returns int as $$ select  1 $$ language sql;select f()",
            "create function f() returns int as $$ select  1 $$ language sql;SELECT f()",
        ),
        (
            &MySql,
            "delimiter $$\nselect `a b`,count(*) from t$$\ndelimiter ;\nselect 1 # one\n,2",
            "delimiter $$\nSELECT `a b`, count(*)\nFROM t$$\ndelimiter ;\nSELECT\n    1 # one\n    ,\n    \
             2",
        ),
        (
            &Sqlite,
            "select [a b],:id from t where x is not null",
            "SELECT [a b], :id\nFROM t\nWHERE x IS NOT NULL",
        ),
    ];
    for (driver, query, expected) in cases {
        let text = driver.format(query);
        assert_eq!(text.as_deref(), Some(*expected));
    }
}

/// Puts the cursor at the `|`.
fn names(driver: &dyn Driver, query: &str) -> Option<String> {
    let cursor = query.find('|').unwrap();
    let text = query.replace('|', "");
    let wanted = driver.names_at(&text, cursor)?;
    let table = |table: &Table| table.label(None);
    let names = match wanted.names {
        Names::Tables { schema } => format!("tables of {}", schema.as_deref().unwrap_or("all")),
        Names::Columns(tables) => {
            let tables: Vec<_> = tables.iter().map(table).collect();
            format!("columns of {}", tables.join(" "))
        }
    };
    Some(format!("{}: {names}", wanted.written))
}

#[test]
fn knows_which_names_fit() {
    for (query, expected) in [
        ("SELECT * FROM or|", Some("or: tables of all")),
        ("SELECT * FROM |", Some(": tables of all")),
        ("SELECT * FROM a, b|", Some("b: tables of all")),
        ("SELECT * FROM sales.o|", Some("o: tables of sales")),
        ("SELECT 1 FROM a JOIN c|", Some("c: tables of all")),
        ("UPDATE o|", Some("o: tables of all")),
        ("INSERT INTO a|", Some("a: tables of all")),
        ("SELECT na| FROM orders", Some("na: columns of orders")),
        (
            "SELECT id, na|\nFROM orders o JOIN s.lines AS l",
            Some("na: columns of orders s.lines"),
        ),
        (
            "SELECT o.| FROM orders o JOIN lines l",
            Some(": columns of orders"),
        ),
        (
            "SELECT * FROM orders WHERE orders.i|",
            Some("i: columns of orders"),
        ),
        (
            "SELECT * FROM orders WHERE a = 1 AND b|",
            Some("b: columns of orders"),
        ),
        (
            "SELECT * FROM orders WHERE lower(b|) = 1",
            Some("b: columns of orders"),
        ),
        ("UPDATE orders SET n|", Some("n: columns of orders")),
        ("INSERT INTO orders (a, b|)", Some("b: columns of orders")),
        (
            "SELECT * FROM a; SELECT x| FROM b; SELECT * FROM c",
            Some("x: columns of b"),
        ),
        (
            "SELECT * FROM a WHERE b IN (SELECT c| FROM d)",
            Some("c: columns of a d"),
        ),
        // Only a keyword, a new name or nothing can stand here.
        ("SELECT * FROM orders w|", None),
        ("SELECT id f|", None),
        ("SELECT 'na|' FROM orders", None),
        ("SELECT 1 -- na|\nFROM orders", None),
        ("SELECT 1|", None),
        ("SELECT n|ame FROM orders", None),
        ("SELECT na|", None),
        ("se|", None),
        ("|", None),
    ] {
        for driver in ALL {
            let found = names(driver, query);
            assert_eq!(found.as_deref(), expected, "{:?}: {query}", driver.kind());
        }
    }
    assert_eq!(
        names(&SqlServer, "SELECT * FROM a\nSELECT b| FROM c").as_deref(),
        Some("b: columns of c")
    );
    assert_eq!(
        names(&SqlServer, "SELECT * FROM [my t|]").as_deref(),
        Some("my t: tables of all")
    );
    assert_eq!(SqlServer.names_at("FROM [a]", 7).unwrap().range, 5..8);
}

#[test]
fn names_get_quotes_only_if_they_need_them() {
    for (driver, name, expected) in [
        (&SqlServer as &dyn Driver, "Orders", "Orders"),
        (&SqlServer, "order", "[order]"),
        (&SqlServer, "a]b", "[a]]b]"),
        (&PostgreSql, "orders", "orders"),
        (&PostgreSql, "Orders", "\"Orders\""),
        (&PostgreSql, "select", "\"select\""),
        (&MySql, "my orders", "`my orders`"),
        (&MySql, "1a", "`1a`"),
        (&Sqlite, "a\"b", "\"a\"\"b\""),
    ] {
        assert_eq!(driver.quoted(name), expected);
    }
}
