# 8. Export all rows by running the query again

Date: 2026-12-25. Status: accepted.

**Decision.** Timora loads the first 1,000 rows of a query, but an export has all
of them. If the limit was reached, the export runs the query again on the same
session and database and writes the rows to the file as they arrive. It does that
without asking only if the script is certain to change nothing.

The SQL Server driver decides that in `sql_server/reads.rs`. It accepts `SELECT`,
`WITH`, `DECLARE` and `USE`, and only functions it knows. Everything else is a no:
other statements, functions of the user, text it cannot read clearly. A wrong no
costs a question, a wrong yes could change data twice.

**Why not something else.**

- The driver reads the rows past the limit anyway, so it could keep them in a file
  in case of an export. That would put a copy of every large table a user looks
  at on their disk, without them knowing.
- Rolling back the second run does not undo everything, for example numbers taken
  from a sequence, and holds locks.

**Cost.** The second run takes as long as the first. If the data changed in
between, the file has the new data. A query that creates a temporary table fails
the second time, because the table exists already.

**Revisit if** users are asked too often about queries that only read. Then teach
`reads.rs` more, with tests.
