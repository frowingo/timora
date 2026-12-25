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
the text is available, and the number of an error, not the severity or line of a
message.

The name of the current database is read in the same way, from the event of a
second line. `the_current_database_is_known_and_can_be_changed` guards it.

The number of changed rows has no event of its own in `tiberius`. Our
[patch](0005-patched-tiberius.md) adds one, found by its module and not its line.
`statements_say_how_many_rows_they_changed` guards it.

`tracing` can switch an event off for the whole program when the first thread to
report it has no listener. The driver keeps two idle listeners to prevent that;
see `keep_listening`.

**Revisit if** `tiberius` returns messages itself. We could also add the rest to
our patch.
