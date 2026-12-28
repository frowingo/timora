# 21. PostgreSQL through tokio-postgres

Date: 2026-12-26. Status: accepted.

**Decision.** `timora-drivers/src/postgres.rs` uses `tokio-postgres`, as
[decision 2](0002-native-drivers.md) says, with TLS from `rustls`. It needs PostgreSQL 12
or later.

**Values arrive as text.** Queries go through the simple protocol, so the server writes
each value itself. Every type can be shown, also those of extensions, and nothing has to
be decoded here. That protocol does not say the type of a column in this library, so a
statement that can return rows is prepared first, only to learn its columns.

**Scripts.** The driver splits a script at `;` and runs one statement after another, each
in its own transaction unless the script says `BEGIN`. That is what `psql` does. The
first error ends the script; what ran before it stays. Sending the text as a whole would
put all of it into one transaction, where `CREATE DATABASE` and `VACUUM` are not allowed.

**Order.** The library delivers rows and messages on separate ways. `Wire` in
`postgres/link.rs` drives the connection itself and reads only when everything before was
taken. So messages stand between the right rows, and a slow reader slows the server.

**Cancelling.** The signal goes over a second connection. It can arrive too early or too
late, and the server does not say which. The server closes that connection once it has
passed the signal on, and the driver waits for this (`postgres/signal.rs`), which the
library does not: a late signal stopped the next statement. Then the driver asks
`SELECT 1`, sends the
signal again every half second, and uses the connection only if that question was
answered. Without an answer in five seconds the connection is closed.

**Encryption.** It is always tried. A server without it is refused, before the user name
or the password is sent, unless it is on this machine or "Trust server certificate" is on.
Many servers in a local network have none, and other tools connect to them silently. The
certificate is checked with those of the system.

**One database per connection.** The server allows no other, so `Reach` is
`Database { list_from: None }`: every database can list all of them. Without a database in
the form it is the one named like the user, or else `postgres`.

**Editing.** Values are written as text without a type, and the server reads them as the
type of the column. An old value of a type that cannot be compared is compared as the text
that was shown. All changes are saved in one transaction or not at all, and one waits at
most 15 seconds for a row that somebody else holds.

**Colours.** PostgreSQL has its own `Highlighter`, built like the one of
[decision 9](0009-highlighting.md). A tab now has the colours of the database it is
connected to, and no longer those of the first driver with SQL.

**Not supported.** `COPY` with `STDIN` or `STDOUT`; signing in with a certificate or
Kerberos; a certificate authority of your own; `options`; several hosts; Unix sockets. A
connection string with one of these says so.

**Known limits.**

- A `COMMIT` in a transaction that has failed undoes it, and the server says that only in
  a way the library does not pass on. The error before it was shown.
- The type of a domain is shown as the type it is based on.
- Before PostgreSQL 14, a table that was never analysed looks like an empty one. Both
  have no estimate there.
- Functions and types that belong to an extension are not listed. Partitions stand among
  the tables.
