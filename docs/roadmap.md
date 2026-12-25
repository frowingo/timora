# Roadmap

Goal of v0.1: connect to a database, see its tables with row counts, and run
simple queries without the app ever freezing.

## Phase 0: foundation

- [x] Cargo workspace, pinned toolchain and pinned GPUI Kit
- [x] Main window: connections sidebar, query tabs, editor, output, status bar
- [x] Agent memory, decisions and documentation
- [x] CI on macOS
- [ ] CI on Linux, so cloud agents can rely on it (added, first run pending)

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
- [ ] Edit a saved connection
- [x] Explorer: databases, schemas, tables, estimated row counts
- [x] Run a query, show results in a virtualised table, show messages
- [x] Cancel a running query from the interface. If the session ends, reconnect
  and say that it was reset
- [ ] Split a script at `GO`. The server does not know it and reports an error
- [ ] Say how many rows an `INSERT`, `UPDATE` or `DELETE` changed. The driver
  does not report it yet
- [ ] Copy cells and rows from a result
- [ ] Highlight T-SQL: the SQL grammar does not know `TOP`, so the rest of that
  statement loses its colours
- [ ] Ask before closing a tab that has text in it (it is lost today)

## Phase 2: PostgreSQL and MongoDB

- [ ] PostgreSQL driver
- [ ] MongoDB driver: `find`, `aggregate`, `count`; table and JSON results

## Phase 3: MySQL and SQLite

- [ ] MySQL driver
- [ ] SQLite driver

## Phase 4: v0.1

- [ ] Tests for very large results, dropped connections and slow servers
- [ ] Limit the size of a single value. Only the number of rows is limited today
- [ ] macOS app bundle

## Later

Editing rows, autocomplete, export, query history, Redis, Entra ID sign-in,
SSH tunnels, Windows and Linux packages.
