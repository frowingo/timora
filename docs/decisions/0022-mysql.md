# 22. MySQL through mysql_async

Date: 2026-12-26. Status: accepted.

**Decision.** `timora-drivers/src/mysql.rs` uses `mysql_async` (MIT or Apache-2.0), as
[decision 2](0002-native-drivers.md) planned, with rustls like the other drivers.

**Cancelling.** MySQL has no signal for it on the connection itself. `KILL QUERY` is sent over a
second connection, and the first one reads its response to the end, so the session with its
transaction and temporary tables stays. `KILL QUERY` can come too late and would then stop the
next query, so a small query checks that first. If the server does not react within five seconds, the
driver ends the whole connection with `KILL` and waits until the server has done it. Behind one address there can be several servers. The
second connection compares the name of the server, and does not stop anything on another one.
The message then says that the query may still be running.

**The row limit** stops a query in the same way, if it is certain that it only reads. All others run to
their end.

**Scripts** are split here, not by the server, because it does not say to which statement an error
belongs. `DELIMITER` works. An error ends the script, and what came before it stays.

**Always encrypted.** A server without TLS is refused, as for SQL Server. Certificates are checked with
those that the system trusts. MySQL makes its own when it is installed, so a local server needs
"Trust server certificate".

**Rows that were found count as changed**, also when they already had the new value. Other
programs often count only those that differ. `ROW_COUNT()` follows this too.

**Editing.** All changes are saved in one transaction in strict mode, so nothing is cut without an
error. Tables of an engine without transactions, such as MyISAM, keep the changes before an
error, and the driver says how many. Geometry is only shown.

**No local files.** `LOAD DATA LOCAL` is refused, because a server could ask for any file.

**MariaDB** speaks the same protocol. The tests run on MySQL 8.4. They were tried once on
MariaDB 11.8, where only expectations that are particular to MySQL failed.

**Cost.** Cancelling needs a free connection on the server. With none left the query goes on.

**Revisit if** users have servers without TLS that they cannot change.
