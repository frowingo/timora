# 14. MongoDB queries: shell syntax, reading only

Date: 2026-12-25. Status: accepted.

**Decision.** A query for MongoDB is written as in its shell,
`db.users.find({ age: { $gt: 30 } }).sort({ name: 1 })`. `mongo/shell.rs` reads
that with a small parser of its own. It only runs what reads.

**Why this syntax.** People know it, and examples and other tools use it. Plain
JSON would need quotes everywhere and has no place for `sort` or `limit`.

**Why not a JavaScript engine.** It would be a large dependency that runs code,
for queries that are nearly always one call. The parser knows calls on `db` and
the values in them: unquoted names, single quotes, comments, regular expressions,
`ObjectId`, `ISODate`, `UUID`, `NumberLong`, `NumberDecimal` and the like, and Extended
JSON, so a value copied from a result works in a query. Variables, functions and
arithmetic are errors that name the line and what is supported.

**What runs.** `find`, `findOne`, `aggregate`, `countDocuments`,
`estimatedDocumentCount` and `distinct`, with `sort`, `skip`, `limit` and some other
methods. Several queries can follow each other, and the first error ends the run.

**Why reading only.** The first need is to look at data. A tool that cannot write
cannot destroy anything by mistake, and an export can run a query again without
asking. Methods that write, `$out` and `$merge` are refused before anything is
sent. That includes every query of the text, not only those before the refused one.
This is a rule of Timora, not a protection on the server: use a user with the role
`read` for that.

**Where a new method goes.** `Action` in `mongo/shell.rs` and `execute` in
`mongo.rs`. A writing one also has to change `Driver::only_reads`, which is always
true for MongoDB today.

**Editing.** "Edit Data" does write, through calls of its own and not through a query.
See [decision 17](0017-editing-rows.md).

**Revisit when** users need more of the shell.
