# 5. Use a patched copy of tiberius

Date: 2026-12-24. Status: accepted. Replaces
[0004](0004-cancel-closes-the-connection.md), which describes the problem.

**Decision.** `vendor/tiberius` is `tiberius` 0.13.0 plus `vendor/tiberius.patch`.
The patch makes `cancel_query` read up to the server's confirmation, also when
the response was left in the middle of a row. A cancelled query then keeps its
connection, with its temporary tables, `SET` options and open transaction.

It also reports, as a `tracing` event, how many rows a statement affected and
which kind of statement it was. `tiberius` leaves the number out of the streams
we read, and never returns the kind. See [0003](0003-sql-server-messages.md).

It can also drop the end of a long value while reading it, and says which values
were cut and how long they are (`Client::set_value_limit` and `Row::cut_values`).
See [0019](0019-size-limits.md).

The driver still asks the server a question after each cancel, and closes the
connection if the answer is wrong or takes longer than five seconds.

**Why.** Losing an open transaction because of a cancelled query is a bad
surprise, and no release of `tiberius` has the fix.

**Upkeep.** Nobody has to remember the copy. `.github/workflows/tiberius.yml`
runs every Monday and opens an issue for a new release, saying whether our patch
still applies, and for a security advisory. The issue lists the steps. It also
fails if the copy differs from the published crate plus the patch. It cannot see
a problem that has neither a release nor an advisory. GitHub pauses scheduled
workflows in public repositories after 60 days without activity; it sends an
email, and one click turns them on again.

**Changing it.** Never edit `vendor/tiberius` by hand. Change the patch, then run
`scripts/vendor-tiberius.sh 0.13.0`.

**Revisit if** a release has the fix, returns the affected rows and can limit a value. Then delete the copy, the patch, both
scripts and the workflow. Offering the patch to the project would speed that up.
