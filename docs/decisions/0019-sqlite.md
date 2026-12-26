# 19. SQLite inside of Timora

Date: 2026-12-26. Status: accepted.

**Decision.** `timora-drivers/src/sqlite.rs` uses `rusqlite` (MIT) with SQLite compiled in
(public domain), as [decision 2](0002-native-drivers.md) planned. The version that comes with
macOS or Linux is not used: it can be old, and Apple's is built with other options.

**A connection is a file.** The path is saved in `host`, and `port` is 0. There is no user, so
there is no password, and the keychain is not touched. Its only database is called `main`,
SQLite's own name for it. `ATTACH` works in a query for as long as the session lasts, but the
explorer does not show what was attached.

**No file is created.** A wrong path is an error, not a new empty database.

**Threads.** SQLite runs in this process and blocks until it is done. Each request runs on a
blocking thread of Tokio (`sqlite/worker.rs`), and rows go through a bounded channel.

**Cancelling** uses `sqlite3_interrupt`, and the session stays. If the statement does not end
within five seconds, for example on a network disk that does not answer, the connection is given
up. SQLite undoes a transaction when a change in it is interrupted. The message says so.

**The row limit** ends a statement that only reads, because SQLite computes a row when it is asked
for it. Changes run to their end.

**An error ends the script.** What came before it stays, unless the user began a transaction.

**Editing.** SQLite stores nearly any value in any column, so `five` in an `INTEGER` column would be
accepted. The driver refuses it, unless there was text before. A value in a column without a type
keeps the type it had. Foreign keys are checked, which is not SQLite's own default but that of
the build in `rusqlite`.

**Locks.** Timora waits five seconds for another program that writes, then shows an error.

**Cost.** A C library of 9 MB of source to compile, and a C
compiler on every machine that builds Timora.

**Not included.** Encrypted files, creating a file, extensions, and values for parameters
such as `:id`.

**Revisit if** users ask for encrypted files. SQLCipher is a different build of the library.
