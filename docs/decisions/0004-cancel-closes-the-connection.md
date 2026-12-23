# 4. Cancelling a SQL Server query closes its connection

Date: 2026-12-23. Status: accepted as a safe start; the owner decides whether to
go further.

**What we found.** `Client::cancel_query` in `tiberius` 0.13.0 does stop the
query on the server. We tested this against SQL Server 2022. But it cannot keep
the connection in the usual case:

- SQL Server ends the interrupted response in one message and confirms the
  signal in a second one.
- `tiberius` gives up after the first ("Never got a DONE token acknowledging the
  Attention signal") and leaves the second unread.
- The next query then gets the confirmation as its answer, and the query after
  that gets the answer of the one before. **A user would see the wrong
  results.** Cancelling twice does not help, because the server confirms twice.

**Decision.** Send the signal, then ask the server a numbered question. Keep the
connection only if the right answer comes back, and close it otherwise. The
session then ends, and the app has to open a new one.

**Cost.** After most cancelled queries the tab loses its temporary tables, `SET`
options, chosen database and open transaction, which the server rolls back. The
app must reconnect and should say so.

**Alternatives.**

- Patch `tiberius` to read on until the confirmation. The change is small, in
  `flush_done_attention`, but we would carry a copy until a release has it. It
  could return messages as well, which would replace
  [0003](0003-sql-server-messages.md). A cancel inside a row needs care too: the
  rest of that row must be read first.
- Move to `mssql-client`, which is newer and less used. Not evaluated.

**Revisit if** `tiberius` fixes this. The test
`the_signal_stops_the_server_and_a_client_that_stops_waiting_does_not` fails on
purpose when it does.
