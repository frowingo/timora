# 19. Limit the size of values and results

Date: 2026-12-26. Status: accepted.

**Problem.** Only the number of rows was limited. A test with SQL Server loaded 100 rows
of 5 MB into 500 MB of memory, so the usual 1,000 rows could take gigabytes and end the
app. Drawing a long value was never a problem, except inside a document. But documents
with many fields that others do not have stopped the interface: 0.9 seconds for 50
documents of 10,000 fields and 22 seconds for 100,000, in optimised code.

**Decision.**

- A value is loaded up to 10 MB, which is also the largest text a tab opens. The user is
  told how many values were cut, and an export has all of them.
- The rows of a query take at most 256 MB together, about as measured in memory. The first
  row is always shown. The rest is dropped like rows past the row limit, and the user is told.
- The position of each field in each document is remembered instead of searched.

**Why cut in the driver library.** `SET TEXTSIZE` would let the server do it. But it changes
the session of the user, does not apply to `xml`, and can end in the middle of a character,
which `tiberius` reports as an error that ends the connection. So the patch of
[0005](0005-patched-tiberius.md) reads the rest of a value and forgets it. That costs time for
the network, as for rows past the limit, and cancelling works meanwhile.

**Why not load the rest on demand.** Nothing says which row a cell of any query came from.
Running the query again is what an export does already, with the question it needs if the
query may change data.

**Not solved.** An export holds each value whole, so one of 2 GB still needs several
gigabytes of memory.

**Revisit if** users often need values above 10 MB on the screen.
