# 26. Delete rows in "Edit Data"

Date: 2027-01-02. Status: accepted. Adds to [decision 17](0017-editing-rows.md).

**Decision.** Selected rows can be deleted with "Delete…" or the menu of a row. A question names
the number of rows and the table, and Cancel has the focus. Then they are deleted at once. They do not wait
for Save, so that one click never saves changes and deletes rows together.

**Only the row that was seen.** As for a change, the row is found by its key, and the values
that were read are compared. If somebody changed it meanwhile, nothing is deleted and the
user is told. A field that was added to a document meanwhile is not noticed, and neither is a
change behind the part of a long value that was loaded.

**All or nothing** on SQL Server, PostgreSQL, SQLite, and MySQL tables with transactions.
MongoDB deletes one document after another and stops at the first error. The user sees how many
are gone.

**Not possible** in tables without a key, and in Azure Cosmos DB, which is read only.

**Revisit if** users want to undo it.
