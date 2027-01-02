# Roadmap

Goal of v0.1: connect to a database, see its tables with row counts, and run
simple queries without the app ever freezing.

## Phase 0: foundation

- [x] Cargo workspace, pinned toolchain and pinned GPUI Kit
- [x] Main window: connections sidebar, query tabs, editor, output, status bar
- [x] Agent memory, decisions and documentation
- [x] CI on macOS
- [x] CI on Linux, so cloud agents can rely on it

## Phase 1: SQL Server, end to end

- [x] A SQL Server container for driver tests, skipped with a clear message where
  Docker is missing
- [ ] Run the driver tests on Apple Silicon
- [x] Driver contract in `timora-core` and the Tokio bridge
- [x] SQL Server driver: connect, list, estimate row counts, query, messages,
  cancel. The steps below connect it to the interface
- [x] Patch `tiberius`, so that a cancelled query keeps its connection. See
  `docs/decisions/0005-patched-tiberius.md`
- [x] Add, test, save and delete a connection. Passwords go through a small
  interface: the system keychain in the app, memory in tests
- [x] Edit a saved connection
- [x] Explorer: databases, tables, estimated row counts
- [x] Show the tables of all schemas in one list, and icons for connections,
  databases and tables
- [x] Run a query, show results in a virtualised table, show messages
- [x] Cancel a running query from the interface. If the session ends, reconnect
  and say that it was reset
- [x] Split a script at `GO`
- [x] Say how many rows an `INSERT`, `UPDATE`, `DELETE` or `MERGE` changed
- [x] Copy cells and rows from a result
- [x] Select rows with Shift from any cell, in a result and in "Edit Data"
- [x] A cursor on every line up to a click with Shift and Option
- [x] Fold arrays and objects in JSON
- [x] Export all rows of a result to Excel or CSV, also past the row limit
- [x] Highlight T-SQL, also while a statement is unfinished
- [x] Keep open tabs, so they are there again at the next start. Quitting does not
  ask, closing a tab with unsaved text does
- [x] Save a tab to a file, and open files: SQL, JSON and other text
- [x] Find out whether a new tab is SQL, JSON or plain text, and beautify JSON
- [x] Azure SQL Database: a connection for each database, redirects at sign-in and
  paused databases. Tested with a fake server only
- [x] List databases and tables and run queries on a real Azure SQL Database
- [ ] Check a redirect at sign-in and a paused database there
- [x] Fill the connection form from a connection string, and accept
  `tcp:host,port` as the server
- [ ] Decide whether to warn about an open transaction when closing a tab or
  quitting. The driver would have to ask for `@@TRANCOUNT` after each run

## Interface design

Icon, themes and window as described in `docs/design/README.md`.

- [x] Load the two themes, with the app's own colours in one module
- [x] Choose the theme, and keep the choice
- [ ] Change the app icon with the theme. Needs a way around the ban on `unsafe` code,
  see `docs/design/README.md`
- [x] Window frame: status bar, tabs, toolbar and connection state
- [x] Start screen when no tab is open
- [x] Search for tables and commands from the title bar
- [x] Activity bar with the connections and the settings
- [x] Settings: the theme, and light, dark or the same as the system
- [x] The font of the interface, from those the system has
- [x] Files of any type can be dropped on the window; pictures are shown
- [x] History: the queries that ran, with a search. See
  `docs/decisions/0016-query-history.md`
- [x] The explorer shows what a database and a table contain, in folders
- [x] Menu on each table: its first rows, its design, and editing its data. See
  `docs/decisions/0017-editing-rows.md`
- [x] Files: folders that stay open across restarts, with every file in them
- [x] A click on JSON in a result opens it in a tab

## Phase 2: MongoDB and PostgreSQL

- [x] MongoDB driver: connect, list, estimate counts, `find`, `aggregate`, counts and
  `distinct`, cancel. Queries only read. See `docs/decisions/0013-mongodb.md` and
  `docs/decisions/0014-mongodb-queries.md`
- [x] Choose the kind of database in the connection form, and read `mongodb://` and
  `mongodb+srv://` addresses
- [x] Collections in the explorer. Open one with a double click
- [x] Documents as a table and as JSON, and export to Excel, CSV and JSON
- [ ] Check MongoDB on a real Atlas cluster: SRV, TLS, an address that is not
  allowed, and a user who may not list databases
- [x] PostgreSQL driver: connect, browse, query, cancel and edit rows, with its own
  colours, and `postgresql://` addresses. See `docs/decisions/0021-postgresql.md`
- [ ] Check PostgreSQL on a real hosted server, such as Neon, Supabase or Azure: the
  certificate, and a pooler in front of the server

## Phase 3: MySQL and SQLite

- [x] MySQL driver: connect, list, query, cancel, edit rows. See `docs/decisions/0022-mysql.md`
- [x] SQLite driver: connect to a file, list, query, cancel, edit rows. See
  `docs/decisions/0020-sqlite.md`

## Phase 3b: Azure Cosmos DB

- [x] Driver for the NoSQL API: connect with a key or a connection string, browse, query
  one container, show the request units, export. Read only. See
  `docs/decisions/0023-cosmos-db.md`
- [ ] Check it on a real account: the key, the firewall, the units, a container with
  several partitions

## Phase 4: v0.1

- [x] Tests for very large values and results, and for dropped connections
- [ ] Tests for slow servers
- [x] PostgreSQL: a cancelled query can no longer stop the one after it, which happened when
  the signal was late (`postgres/signal.rs`)
- [x] Limit the size of a single value and of all rows together. See
  `docs/decisions/0019-size-limits.md`
- [x] macOS app in a disk image, with a script and a workflow. See `docs/releasing.md`
- [ ] Build it signed with the owner's Developer ID certificate, and check that macOS asks
  for a password of the keychain only once
- [ ] Have Apple check it (notarization), before anyone else gets it
- [ ] List the licences of all libraries in the app, before anyone else gets it

## Writing queries faster

- [x] Ask before a `DELETE` or `UPDATE` without `WHERE` runs, lay out SQL, and offer the names of
  tables and columns. See `docs/decisions/0024-reading-queries.md`
- [x] Sort a result by a click on a column. See `docs/decisions/0025-sorting-loaded-rows.md`
- [x] Search the tables of all databases of the open connections
- [x] Delete rows and documents in "Edit Data". See `docs/decisions/0026-deleting-rows.md`

## Later

Offering names in MongoDB and Azure Cosmos DB queries, and laying out MongoDB queries, Redis, Entra ID sign-in,
SSH tunnels, Windows and Linux packages.
