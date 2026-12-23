# 2. One native client library per database

Date: 2026-12-23. Status: accepted. For `tiberius`, see what
phase 1 found in [0003](0003-sql-server-messages.md) and
[0004](0004-cancel-closes-the-connection.md).

**Decision.** Use the established Rust client for each database behind our own
contract: `tiberius`, `tokio-postgres`, `mongodb`, `mysql_async`, `rusqlite`.

**Why.** A generic SQL layer would not cover MongoDB, and hides features we
need, above all cancelling a query on the server. `tiberius` 0.13 has
`Client::cancel_query`, which sends the SQL Server attention signal; we read
this in its source but have not run it yet.

**Cost.** More code per database.

**Revisit if** `tiberius` cancellation fails against a real server. The
alternative found so far is `mssql-client`, which is newer and less used.
