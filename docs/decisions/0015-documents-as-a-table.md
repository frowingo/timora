# 15. Documents as a table and as JSON

Date: 2026-12-25. Status: accepted.

**Decision.** Documents are shown as a table with a column for each field of the
first level, and the user can switch to formatted JSON. JSON is always Extended
JSON where plain JSON would lose something.

**Why a table first.** It is what the rest of Timora does, and most collections
have similar documents. The driver still delivers documents; only
`query/result.rs` makes columns of them.

**The table.**

- Columns appear in the order in which their fields are first seen, and are added
  while documents arrive.
- A field that is missing is an empty cell, and `null` says `null`. Nested values are
  shown as JSON in the cell.
- At most 500 columns are shown, and the user is told. JSON always has all fields.

**JSON.** ObjectId, dates, 64-bit integers that a JavaScript number cannot hold,
Decimal128, binary and the other types of BSON are written as `{"$oid": …}`,
`{"$date": …}` and so on. MongoDB's own tools read them back. The view shows at most
4 MB, because the editor holds all of its text, and says so. Copying and exporting
have no such limit.

**Exports.** JSON is an array with one document on each line. CSV and Excel need all
names before the first row, but a later document can have a new field. So the
documents first go to a temporary file without a name, which the system removes even
after a crash. Missing fields and `null` are both empty there; only JSON keeps the
difference. More than 16,384 fields are an error that suggests JSON.

**Revisit if** users want nested fields as columns of their own.
