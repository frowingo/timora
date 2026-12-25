# 16. Keep a history of queries in a file

Date: 2026-12-25. Status: accepted.

**Decision.** Every query that is run is written to `history.json` in the user's own
data folder, next to the open tabs, with its connection, its database and the time. A
click on it opens it in a tab. It does not run by itself, because it could change data.

**Limits.** The last 500 queries and 4 MB of text. The same query in the same place is
there once and moves to the top. The file is written after each run, so it has to stay
small.

**Secrets.** Queries can contain passwords, and this keeps them longer than an open tab
does. As with the [open tabs](0010-kept-tabs.md), on macOS and Linux only the user can
read the file, and it is not encrypted. The user can remove one query or all of them.
Results, and the password of a connection, are never in it.

**Two running Timoras.** `Stored` in `timora-app/src/disk.rs` applies each change to
what the file holds at that moment, under a lock, so neither undoes the changes of the
other. The list of folders in `folders.json` works the same way.

**Considered.** SQLite would allow far more queries, but adds a large C library.
