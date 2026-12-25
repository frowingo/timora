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

**Cost.** It builds the whole sheet in memory. That is fine for the rows Timora
loads. It cannot change an existing file, which we do not need.

**Revisit if** exporting should cover more rows than are loaded. The library has
a mode that writes while rows arrive.
