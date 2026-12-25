# 17. Edit rows without a query

Date: 2026-12-25. Status: accepted.

**Decision.** "Edit Data" shows some rows of a table or documents of a collection, and
writes what the user typed when they press Save. The driver builds and runs the
statements. The app gives it the key, the old and the new text of each changed cell.

**A row needs a key.** A row is found by its primary key, or a unique index without NULLs. A
table without one shows its rows read-only, with the reason. New rows can still be added.
MongoDB uses `_id`.

**Nobody else's change is overwritten.** An update also compares the values that were
read. If somebody changed them, nothing is written and the user is told.

**SQL Server** writes all changes in one transaction: either all are saved or none. It
waits at most 15 seconds for a lock. The server turns the text into the type of the column,
so its own rules and errors apply.

**MongoDB** has transactions only on a replica set. So changes are saved one after
another and stop at the first error. The user sees how many were saved, and the rest
stays in the table. A value keeps its type, as long as the text fits it. Columns come from
the documents on the screen, because a collection has no fixed ones.

**Not included.** Deleting rows, and changing the design of a table. Nobody asked for them
yet, and each can destroy more than one cell. A query can do it on SQL Server. The `_id` of a
document cannot be changed, because MongoDB does not allow it.

**Revisit when** users ask for one of these.
