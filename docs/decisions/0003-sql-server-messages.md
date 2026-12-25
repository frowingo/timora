# 3. Read SQL Server messages from tracing events

Date: 2026-12-23. Status: accepted.

**Decision.** `sql_server/messages.rs` installs a `tracing` subscriber around
each read from `tiberius` and collects two of its events: informational messages
and errors. `tiberius` is pinned to an exact version.

**Why.** `tiberius` 0.13 decodes the output of `PRINT` and similar messages but
has no API that returns them. The events come in the right order between rows,
and this needs no copy of the library.

**Cost.** The informational event is recognised by its line in the source of
`tiberius`, so every upgrade must check it. The test
`messages_arrive_in_order_and_errors_have_a_line` fails when it has moved. Only
the text is available, not the number, severity or line of a message. The number
of affected rows (`5 rows affected`) is not available for queries at all.

The name of the current database is read in the same way, from the event of a
second line. `the_current_database_is_known_and_can_be_changed` guards it.

**Revisit if** `tiberius` returns messages itself. Since
[0005](0005-patched-tiberius.md) we could also add this to our patch.
