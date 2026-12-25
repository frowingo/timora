# 7. Write Excel files with rust_xlsxwriter

Date: 2026-12-25. Status: accepted.

**Decision.** Exporting to Excel uses `rust_xlsxwriter`. Tests read the files
back with `calamine`, a separate project, so that a mistake in the writer is not
hidden by its own reader. CSV is a few lines of our own, tested with the `csv`
crate.

**Why.** It is maintained by the author of the long-established Python library
`XlsxWriter`, is widely used, writes in pure Rust and has few dependencies. It
writes text as text, refuses what Excel does not allow, and escapes characters
that would make a damaged file.

**Cost.** Its "constant memory" mode, which we use so that a file can have
millions of rows, needs the space of the unpacked sheets in the folder of the
file while it works. It cannot measure columns, so we set their widths from the
first rows. The library cannot change an existing file, which we do not need.

**Revisit if** it is no longer maintained.
