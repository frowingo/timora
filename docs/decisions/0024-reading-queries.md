# 24. Read the text of a query without a parser

Date: 2027-01-02. Status: accepted.

**Decision.** The warning about a missing `WHERE`, the layout of SQL and the names offered
while typing all work on the tokens that the highlighting already has
(`timora-drivers/src/sql`). There is no parser with a grammar.

**Why.** A parser would need the grammar of four products, and it gives up on a query that
is unfinished, which is when names are needed. Tokens are enough to know the statements, the
brackets and the clauses. Comments and texts are tokens of their own, so a `WHERE` in them does not
count, and neither does one of a query in brackets.

**The warning** covers SQL Server, PostgreSQL, MySQL and SQLite. It looks at each
statement of what would run. It asks too often rather than too rarely: `DELETE TOP (10)` without
`WHERE` asks as well. It does not see:

- SQL inside a text or a body in dollar quotes, such as `EXEC ('…')` and `DO $$…$$`
- `TRUNCATE` and `DROP`, which say what they do
- a `WHERE` that is always true

MongoDB and Azure Cosmos DB queries in Timora only read, so there is nothing to ask.

**The layout** changes only spaces, line breaks and the case of keywords. `MERGE` and statements that
change the design of a table stay as they are. Azure Cosmos DB has it too. MongoDB does not.

**Names** are offered in the four SQL databases: tables behind `FROM`, `JOIN` and the like, and columns of the
tables that the statement names. Keywords are not offered. A text above 1 MiB gets no names.

**Cost.** Each new kind of statement that should be understood is code of ours.

**Revisit if** users need the columns that a query in brackets or `WITH` makes, or the warning misses a
statement that it should see.
