# Architecture

## Crates

| Crate | Owns | Must not contain |
| --- | --- | --- |
| `timora-core` | Shared models; from phase 1 the driver contract | UI or database client code |
| `timora-drivers` | One module per database | UI code |
| `timora-app` | Windows, views and commands | Queries built for a specific database |

Dependencies point towards `timora-core`. Inside the app, code is grouped by
feature (`explorer`, `query`), not by kind (`views`, `models`). `workspace`
arranges the features and holds no feature logic. A feature becomes its own
crate when it has enough code to benefit, not before.

## Staying responsive

This is the reason Timora exists. **Status: planned for phase 1.**

- Drivers run on a Tokio runtime with its own threads. The UI thread only sends
  requests and receives events.
- Rows arrive in batches over a bounded channel, so a fast server cannot fill
  memory while the UI is busy.
- Each query has a row limit (default 1,000). The UI says when it was reached.
- Every running query can be cancelled, and cancelling reaches the server.
- Every request carries an identity. A late answer for a closed tab or an older
  request is dropped.
- A failing driver task ends its own connection with an error, not the app.

## Driver contract

**Status: to be designed in phase 1.** It has to fit both SQL and MongoDB:

- Results are either a table or a list of documents. Documents are not forced
  into columns inside the driver.
- A driver states what it supports instead of pretending every database has
  schemas or SQL.
- Listing objects and counting rows are separate calls, so a slow count never
  delays the list.

## Row counts

The explorer shows the server's estimate, marked with `~`. An exact count runs
only when the user asks. `RowCount` in `timora-core` keeps the two apart.

| Database | Estimate from |
| --- | --- |
| SQL Server | `sys.partitions` |
| PostgreSQL | `pg_class.reltuples` (`-1` means never analysed) |
| MongoDB | `estimatedDocumentCount` |
| MySQL | `information_schema.tables` |
| SQLite | No estimate; exact count on request |
