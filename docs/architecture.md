# Architecture

## Crates

| Crate | Owns | Must not contain |
| --- | --- | --- |
| `timora-core` | Shared models, the driver contract and the Tokio bridge | UI or database client code |
| `timora-drivers` | One module per database | UI code |
| `timora-app` | Windows, views and commands | Queries built for a specific database |

Dependencies point towards `timora-core`. Inside the app, code is grouped by
feature (`connections`, `explorer`, `files`, `history`, `query`), not by kind (`views`, `models`). `workspace`
arranges the features and holds no feature logic. A feature becomes its own
crate when it has enough code to benefit, not before.

## Staying responsive

This is the reason Timora exists. The code is in `timora-core/src/bridge.rs`.

- Drivers run on a Tokio runtime with its own threads (`DriverRuntime`). The UI
  thread only sends requests, which never waits, and receives events.
- Rows arrive in batches over a bounded channel, so a fast server cannot fill
  memory while the UI is busy. A driver waits while the channel is full.
- Each query has a row limit (default 1,000). The UI says when it was reached.
- One value is loaded up to 10 MB, and all rows of a query up to 256 MB. See
  [Size limits](#size-limits).
- Every running query can be cancelled, and cancelling reaches the server.
- Every request carries an identity. A late answer for a closed tab or an older
  request is dropped.
- A failing driver task ends its own connection with an error, not the app.

### Using a session

`DriverRuntime::open` returns a `Session` to send requests, the `Events` to read
and a `RequestHandle` for the connection attempt. The connection form shows how
to use them: `start_test` in `timora-app/src/connections/form.rs`.

- A session is one connection and runs one request at a time. The explorer and
  each query tab need their own.
- Keep the `RequestHandle` where the answer is shown. Dropping it cancels the
  request and drops its unread events.
- Every request ends with one `Finished` event. When `Events::recv` returns
  `None` the session is over: open a new one.
- A cancelled SQL Server query keeps its session, unless the server does not
  confirm within five seconds, for example while it undoes a large change.
- `DatabaseChanged` says which database the session uses: after connecting, and
  whenever it changed, also through a `USE` in a query.

### One connection per database

On most servers one connection can look into every database. On Azure SQL
Database it sees only its own. `Answer::Connected` carries a `Reach` that says
which it is, and the interface follows it. See
[decision 12](decisions/0012-connections-per-database.md).

## Driver contract

`Driver` and `Connection` in `timora-core/src/driver.rs`. It has to fit both SQL
and MongoDB:

- Results are either a table or a list of documents. Documents are not forced
  into columns inside the driver.
- Values keep what the database stored. A type that `Value` does not have, such as an
  ObjectId, is `Value::Other` with a text to show and its Extended JSON.
- A driver states what it supports (`Capabilities`) instead of pretending every
  database has schemas or SQL. `default_schema` is the schema whose name the
  interface leaves out, `dbo` for SQL Server.
- Tables are listed for a whole database in one request, and so are row counts.
- Some databases have queries that do not name the table they are for. Then
  `queries_one_table` is set, `QueryRequest::table` says which, and the bridge passes it on
  with `Connection::use_table` before the query.
- A database can charge for reading (`charges_for_queries`). Its driver reports what a query
  used so far with `QueryOutput::charged`.
- `edits_rows` says whether "Edit Data" is offered.
- What depends on the server and not on the product, such as `Reach`, is known
  only after connecting and belongs to the `Connection`.
- The driver understands the ways to write a server and a connection string of
  its product (`Driver::server` and `Driver::connection_string`). Its errors
  never repeat the text, which can contain a password. `Driver::check_settings`
  checks what else the form asks for.
- `Driver::browse` writes the query that shows a collection, for double clicks in
  the explorer. Drivers without it offer nothing to open.
- A driver also reads the text of a query without the server: `unconditional` finds a
  `DELETE` or `UPDATE` without `WHERE`, `format` lays it out, and `names_at` says which names fit
  at the cursor. The SQL drivers share `timora-drivers/src/sql`, and give it their own
  scanner. See [decision 24](decisions/0024-reading-queries.md).
- Listing objects and counting rows are separate calls, so a slow count never
  delays the list.
- Drivers write results to a `QueryOutput`, which applies the limits and builds
  the batches the same way for all of them.

### Row limit

The limit counts the rows of all results of a query together. Past it, the SQL
Server driver reads on and drops the rows. Stopping the query instead would
skip the statements that follow, or undo a change that returns rows. So a
`SELECT` on a large table keeps the server busy after its first 1,000 rows, until
it ends or the user cancels it. MongoDB runs no statement with side effects, so its
driver closes the cursor at the limit. SQLite says which statements only read, and those end at the
limit too. For MySQL the driver knows it only for plain queries (`mysql/reads.rs`). It stops those
and reads the rest of all others. Azure Cosmos DB is not asked for more pages.

A query also keeps at most 100 results and 1,000 messages. Both limits are
stated in the messages.

### Size limits

The number of rows says nothing about memory: one value can have 2 GB. See
[decision 19](decisions/0019-size-limits.md).

- `QueryRequest::value_limit`: a longer value arrives as `Value::Cut`, with its start
  and its whole size. The SQL Server driver never holds the rest in memory. A document
  of MongoDB has at most 16 MB, so nothing in it is cut. SQLite copies only the start. The
  libraries for PostgreSQL and MySQL load each value whole, so there the rest is dropped after its row
  arrived (`Value::cut_to`).
- `QueryRequest::size_limit`: `QueryOutput` adds up what the rows take in memory. Past it
  the result ends as at the row limit, with `SizeLimitReached`.
- A batch is sent after 4 MB even if it is not full.
- An export has no limits (`QueryRequest::complete`), because its rows go to the disk. It
  still holds each value whole, one batch at a time.
- Rows to edit are never cut short: if they are too large together, loading them is an
  error. A value above 2 MB is cut, and can be neither changed nor copied there.
- Whatever handles a `Value` must not pass on the start of a cut one as if it were whole.
- Drawing a cell must not depend on the size of its value or its document.
  `ResultTable` looks at the start of a text, and knows where the fields of each document are.

### Dropped connections

- The error says that the connection was lost and why. If the query was not certain only
  to read, the tab adds that its changes may or may not be saved. Rows that arrived stay.
- The tab connects again by itself, once, and never runs the query again. If that fails, it
  shows why, with "Connect Again".
- A network that goes away says nothing. The connection to SQL Server asks after 30 quiet
  seconds (TCP keepalive), so a waiting query fails after about a minute. A query that is
  sent on a connection that is already dead can wait longer, until the system gives up;
  cancelling ends it within five seconds. MySQL's library sets only the 30 seconds, and the
  system decides when to give up, which can take ten minutes more. MongoDB's driver watches its servers itself.
- `tests/shared/proxy.rs` stands between a driver and its server to cut the connection.

### Scripts for SQL Server

`GO` is a command of Microsoft's tools, not of the server, so the SQL Server
driver splits the text at it (`sql_server/batches.rs`). It counts on a line of
its own, in any case, optionally with a number of repetitions and a `--` comment,
and never inside a string, a quoted name or a comment.

- The batches run one after another in the same session. Cancelling or losing
  the connection stops the ones that follow.
- After a batch that failed the next one runs, as in `sqlcmd` and Azure Data
  Studio. Its error is a message among the others, and the query ends with an
  error such as `1 of 3 batches failed.`
- Lines are counted from the start of the script.

`INSERT`, `UPDATE`, `DELETE` and `MERGE` add a message such as `5 rows inserted`,
also inside a procedure or a trigger. `SET NOCOUNT ON` turns that off.

### Scripts for PostgreSQL

`postgres/statements.rs` splits the text at `;`, but not inside text, names, comments,
`$$ … $$`, brackets or a `BEGIN ATOMIC` body. Each statement is sent alone and the first
error ends the script. See [decision 21](decisions/0021-postgresql.md).

### Queries for MongoDB

`mongo/shell.rs` reads shell syntax such as `db.users.find({})`, and `mongo.rs` runs it.
No query that writes is sent; "Edit Data" writes in another way. See
[decision 14](decisions/0014-mongodb-queries.md). A query needs a database, which
the user chooses above it; `db.getSiblingDB("other")` names another one.

If the user may not list all databases, the explorer shows those the server names
to them and the one from the connection.

### Queries for Azure Cosmos DB

The text goes to the service as it is, without a `;` at the end, and to the container that
is chosen above it (`query/container.rs`). A result is documents, or a table with the column
`value` if its first item is not an object. See [decision 23](decisions/0023-cosmos-db.md).

### Scripts for SQLite

SQLite itself splits the text into statements (`sqlite/script.rs`), so a trigger with several in
it stays whole. The first error ends the script. See [decision 20](decisions/0020-sqlite.md).

### Scripts for MySQL

`mysql/script.rs` splits the text at each `;` and understands `DELIMITER`, which is a command of
the `mysql` program and not of the server. A statement that creates a procedure, a function, a
trigger or an event can contain more of them. Without another delimiter it is sent together with
all that follows, and the server splits it. The first error ends the script. See
[decision 22](decisions/0022-mysql.md).

## Saved connections

`Connections` in `timora-app/src/connections.rs` owns the list. `main` gives it
the file, the keychain, the runtime and the drivers, and tests replace them. A saved
connection has a `DatabaseKind`, which finds its driver. Files from before MongoDB
have only SQL Server and are read as they are; an older Timora refuses the new ones.

- Everything that is not secret is in `connections.json` in the user's
  configuration folder. Passwords are only in the system keychain, stored under
  the identity of the connection. See
  [decision 6](decisions/0006-saved-connections.md).
- Reading and writing the file never happens on the UI thread. Every change
  reads the file again first, so two windows do not undo each other.
- A damaged file is renamed and the user is told where it is. A file that cannot
  be read, or that a newer Timora wrote, is left alone and changes are refused.
- Adding stores the password first, deleting removes it first. If the keychain
  refuses, the list does not change and the user sees why.
- Editing keeps the identity. It writes the file first and then a new password,
  and puts the old details back if the keychain refuses. An empty password keeps
  the saved one, which is read only if the user presses Test.
- MongoDB allows a connection without a user. It has no password, and the keychain is
  not touched. Removing the user deletes the saved password.
- An account of Azure Cosmos DB has a key and no user (`DatabaseKind::has_account_key`).
  The key is kept like a password.
- A connection to SQLite is a file: `host` is the path and `port` is 0
  (`DatabaseKind::is_file`). The form asks only for the file and a name.
- A password is read only when connecting, by `Connections::open`, because the
  system may ask the user. A missing password is an error with its own message.

### Server names and connection strings

`address.rs` of SQL Server, MongoDB, PostgreSQL, MySQL and Azure Cosmos DB reads both. The text itself says which
database it is for, so pasting also chooses the kind of a new connection.

- For SQL Server, the Server field takes `tcp:host,port` as Microsoft's tools do. The form shows
  what it understood after Test or Save. The driver reads the name again when it
  connects, so connections that were saved like that work too. A port in the
  name wins over the Port field.
- "Paste Connection String" fills the form from the clipboard, and so does a
  connection string pasted into the Server field. Only the fields keep something
  of it, and the undo history of the Server field is cleared.
- What Timora does not support is said in the form. A setting it does not know is
  counted but not named: it can be a part of a password with a semicolon that is
  not in quotes.
- A password that is only a placeholder, such as `{your_password}` or stars,
  counts as missing.
- For MongoDB, several servers of a replica set stand in the Server field with commas
  between them. An address that is typed is read at Test or Save, not before its end.
- For Azure Cosmos DB it is `AccountEndpoint=…;AccountKey=…`, or only the URI.
- `Driver::server` must not guess a port. The form reads a saved name again, so a guess
  would replace the saved port.
- For PostgreSQL it can be `postgresql://…`, `host=… dbname=…` or `Host=…;Database=…`.

### Connecting to SQL Server

`sql_server/connect.rs` does it, within 60 seconds and until the user cancels.

- Azure can send the client on to another machine. One such redirect is
  followed, and the certificate then has to be for the new name.
- A paused database on Azure refuses the first sign-in with error 40613 and
  starts. The driver tries again every two seconds until the time is over.
- `connect/tests.rs` has a small server that speaks the start of the protocol,
  because Azure cannot run in a test.

### Connecting to MongoDB

`mongo/connect.rs` does it, within 15 seconds unless an option says otherwise. The
driver finds servers in the background and keeps trying, so the module watches what
each server answers and ends early when all of them fail. Errors name the cause and
what to do, for example that Atlas does not allow this address. See
[decision 13](decisions/0013-mongodb.md).

### Connecting to PostgreSQL

`postgres/connect.rs` does it, within 15 seconds. A server without encryption is refused
before anything about the user is sent, unless it is on this machine or "Trust server
certificate" is on. See [decision 21](decisions/0021-postgresql.md).

### Connecting to MySQL

`mysql/connect.rs` does it, within 15 seconds. The connection is always encrypted, and a server
that cannot do that is refused. MySQL can stop a query only from a second connection
(`mysql/response.rs`), which is opened when it is needed.

### Opening a SQLite file

`sqlite/worker.rs` opens the file and runs every request on a thread that may block. A file that
is missing or something else is an `ErrorKind::File`. No file is created.

### Editing a connection that is open

A session cannot move to another server, and closing it would lose temporary
tables and open transactions. So if the server, the port, the user or MongoDB's options change,
every open session stays where it is until the user reconnects
(`SavedConnection::leads_to_same_place`):

- A tab keeps showing the old name, with a warning that says where it runs and a
  Reconnect button. The explorer marks the connection with "(old details)" and
  offers Reconnect in its menu.
- If such a session is lost, nothing connects to the new server by itself. The
  next run does, and the tab says so.
- New tabs use the new details. Other changes, such as the name, are shown at
  once. A new password or default database is used by the next session.

## Window and themes

The look is described in `docs/design/README.md`. `Workspace` draws the title bar, the
activity bar, the sidebar and the status bar; the rest belongs to `QueryPane`.

- `theme.rs` loads the theme sets from `docs/design/themes`, which are compiled into
  the app, and has the app's own colours (`theme::colors`). A test compares those with
  `app-tokens.json`. No other module names a colour that is not in `cx.theme()`.
- The activity bar chooses the `View` that the sidebar shows: connections, files, history or the
  settings (`settings.rs`). Another view needs a variant and a button there.
- The theme, and whether it is light, dark or follows the system, is chosen in the
  settings, the View menu or the search. `ThemeChoice` holds it and writes it to
  `settings.json`, next to `connections.json`, with the font of the interface. The
  editor and the results keep the monospaced font of the theme. A file that cannot be read means Morpho
  in the mode of the system.
- `search.rs` finds tables and commands. Opening it lets each `Catalog` load the tables of every
  database that its connection can see, one list after another and without expanding
  anything. A connection that only a query uses is opened in the sidebar for it. Where a database needs a connection of its own, the search offers that instead,
  because it can wake up a paused database on Azure. The text below says what is still
  loading and what failed. Choosing a table selects it in the sidebar, and also opens it if its
  driver has a `browse` query. A new command of the menu belongs in its list too.
- Hiding the sidebar or the results moves the focus to the query. Shortcuts do
  nothing while something that is not drawn has the focus.
- The menu bar is built again after a choice, because the theme in use has a mark.

## Explorer

`Catalog` in `timora-app/src/explorer/catalog.rs` holds one open connection: its
session, what has been loaded and what is loading. `Explorer` turns the catalogs
into rows for the kit's tree, which draws only the visible ones.

- `Driver::folders` says which folders are below a database, a folder and an object, such as
  Tables, Programmability and Indexes. The app knows only what a `Folder` is called, so
  a driver for another product shows its own.
- `Place` is where a row stands: a server, a database, a folder, or an object in one.
  Tables and collections come with `list_tables` and get counts. Everything else comes with
  `Connection::list_objects`.
- In the folder Tables are the tables of all schemas in one list, sorted by the
  name shown: `Customers` in the default schema, `jobs.Job` in another.
- The icons are in `icons.rs` and `timora-app/icons`. `icons::connection` picks
  the one of each product, so a new driver adds its own there. An SVG has one
  colour, which the interface sets. A connected server has a dark icon with a green
  dot, one that failed a red dot, and any other a grey icon.
- The menu of a table offers "Select Top 100" ("Show Documents" for MongoDB), "Design" and
  "Edit Data". A double click on a collection also shows its documents.
- A level loads when it is expanded and is kept until it is refreshed. The search and the
  completion can load one that is not expanded. It loads again when the user first
  expands it.
  Refreshing reloads what is visible below it and forgets the rest.
- The session runs one request at a time, so row counts wait until no list is
  loading. A running count is cancelled when a list is needed, and repeated
  afterwards. A failed count leaves the list as it is and shows a warning.
- With `Reach::Database`, each database that is opened gets a connection of its
  own (`DatabaseLink`). If it fails, only the item of that database shows an
  error. It closes after a minute without work, and opens again when needed. The
  list of databases comes from a short connection to `master`. If the user may
  not open that, only the current database is listed, with a warning.
- Dropping a catalog closes its connection. Disconnecting and deleting do that.
- A lost connection is noticed at the next request, not while idle. What was
  expanded is loaded again after connecting again.
- The label of a tree item is what a screen reader says, for example
  `orders, ~1,234,567 rows`. `ListItem` has no role, so a label there is not read.

## Files and history

- `files.rs` shows folders of the user as a tree. A folder is read when it is expanded,
  and all expanded ones again when the files are shown, refreshed, or the window becomes
  active. There is no watcher. Nothing is read before the files are shown the first
  time, because macOS asks the user before an app may look into some folders.
- "Close Folder" only takes it out of the list. Nothing there changes the disk.
- A folder dropped on the window is added. `QueryPane` sends it on as `PaneEvent::Folders`.
- `history.rs` lists the queries that ran. A tab announces each run with
  `TabEvent::Ran`. See [decision 16](decisions/0016-query-history.md).
- Both keep their state with `Stored` in `disk.rs`, in the data folder next to the tabs.

## Queries

`QueryPane` in `timora-app/src/query.rs` holds the tabs. There can be none, and then
it shows the start screen (`query/start.rs`). A `QueryTab`
(`query/tab.rs`) owns the text, the session and the run. `Output`
(`query/output.rs`) shows the results, the messages and what the
row limit left out. `RunStatus` (`query/status.rs`) shows the state of the active tab's
run in the status bar of the window.

- Each tab has its own session. It opens when a connection is chosen or at the
  first run, and stays open between runs, so temporary tables and transactions
  survive. A new tab takes over the connection and database, not the session. The
  first one after the start screen takes over those of the last closed one.
- The database shown is the one the server confirmed. Nothing can run while it
  is being changed.
- With `Reach::Database`, another database means another session. The menu says
  so before, and the tab says afterwards that temporary tables and open
  transactions are gone, if anything ran.
- The selection runs, or all of the text without one. The line of an error is
  counted from the start of the editor.
- Results and messages appear as they arrive and stay after an error or a
  cancellation. Only visible cells and messages are drawn, and a cell shows at
  most the first 300 characters.
- Column names are on the left and numbers on the right.
- The first column of the table on the screen has the numbers of the rows and is not
  part of the result. `ResultTable::data_column` is the way from one to the other.
- "Cancelling" is shown until the server confirms. While still connecting there
  is nothing to confirm, so the attempt is dropped.
- When a session ends, the tab connects again once and says that temporary
  tables and transactions are gone. It never runs the query again by itself. As
  in the explorer, a lost connection is noticed at the next request.
- Open tabs are kept on disk and come back at the next start, without connecting
  or reading a password. See "Tabs and files" below.
- Colours for SQL and shell syntax come from the driver of the tab's connection, or without
  one from the first driver with that language, see
  [decision 9](decisions/0009-highlighting.md).
- Before a run, the tab asks about every `DELETE` and `UPDATE` without `WHERE` in what would
  run (`query/confirm.rs`). Nothing is sent before the answer.
- `query/completion.rs` offers tables and columns. They come from the explorer
  (`Explorer::names`), not from the session of the tab, where an extra request could disturb an
  open transaction. If the connection is closed in the sidebar, this opens it there, unless
  the user disconnected it. A new table is offered after a refresh.
- A click on the name of a column sorts the loaded rows (`query/sorting.rs`), and no query
  runs. See [decision 25](decisions/0025-sorting-loaded-rows.md).
- Dropping a tab closes its session and cancels its query. Deleting the
  connection does the same for every tab that uses it.

### Design and editing

`TableTab` in `query/table_tab.rs` is a tab for one table, next to `QueryTab`. `TabView` in
`query.rs` is one or the other. See [decision 17](decisions/0017-editing-rows.md).

- It has its own session, which opens with the first request, and again when needed after it
  was lost.
- "Design" (`table_tab/design.rs`) shows the answer of `describe_table` and changes nothing.
- "Edit Data" (`table_tab/rows.rs`) shows at most 200, 400 or 1,000 rows, with one
  comparison to choose them. `EditTable` keeps what was typed next to what was read, and
  gives only the difference to `save_rows`.
- The driver turns the text that was typed into a value of the column, and says which
  columns can be changed. The app knows no types.
- After saving, the rows are read again. After an error, what was not saved stays.
- Selected rows are deleted after a question, at once and apart from the other changes,
  which stay as they were typed.
- While there are changes, the rows cannot be chosen again or reloaded. Closing the tab or
  quitting asks, because these changes are not kept on disk, and neither is the tab.

### Tabs and files

`Document` in `query/document.rs` is the text of a tab: its file, its kind and what
is kept of it.

- `Keeper` in `query/kept.rs` writes the open tabs shortly after a change, to
  `~/Library/Application Support/Timora/tabs` on macOS and
  `~/.local/share/timora/tabs` on Linux. Scripts can contain secrets, so only the user
  can read them, and no text goes anywhere else. See
  [decision 10](decisions/0010-kept-tabs.md).
- Whatever closes the window must go through `Workspace::close` or `may_close`,
  which write the tabs a last time and cancel what runs. If the system ends the app,
  the `Keeper` writes when GPUI says that it quits, which gives it 200 ms.
- Ending the app does not wait for an export, so `Unfinished` in `query/export.rs`
  removes its temporary file. After a crash one can stay, named `.timora-…`.
- An open transaction ends with its session, and the server undoes it. Timora does
  not know whether there is one, so it says nothing when quitting.
- A file is written only when the user saves. It is replaced in one step, as UTF-8
  and with its line endings. If it was changed or removed since it was read or
  written, saving asks first.
- A tab without a file is called Query, JSON or Text after its kind, with the lowest
  number that is free (`QueryPane::name_tabs`). That is only a name: `QueryTab::number`
  identifies the tab and is never used again.
- Files come from the dialog or are dropped anywhere on the window. GPUI ignores a drop
  after a key was pressed; `query::see_drags` works around that.
- A file that is not text, or is larger than the limit in `query/text_file.rs`, opens in
  a `FileView` (`query/file_view.rs`) in place of the editor: a picture, the start of
  the text, or what it is. It is never written, and only its path is kept.
- Closing a tab asks only if text would be lost (`query/closing.rs`): it has text and
  no file, or changes that are not in its file.
- A tab is SQL, MongoDB, JSON or plain text (`query/kind.rs`). A query always has the
  language of the connection of its tab; without a connection the text decides. See
  [decision 11](decisions/0011-kinds-of-text.md).

### A cursor on every line

A click with Shift and Option (Alt) in the editor puts a cursor on every line from
the cursor to there. The kit does this only for a drag, so `query/columns.rs` notices
the press before the editor does and sets all cursors when the button goes up. It
gives them to `set_selections` at once: `add_selection` looks at all others each time.
From the end of a line to the end of another it is the end of every line. Otherwise it
is the same columns of every line, or the end of one that is too short.
A test types with 10,000 cursors and prints how long that takes.

### Documents

A result of documents is a table or formatted JSON (`query/json_view.rs`), and the
choice stays for the next run. Both come from the same loaded documents in
`ResultTable`. See [decision 15](decisions/0015-documents-as-a-table.md).

### JSON in a cell

- `ResultTable::is_json` decides whether a cell is drawn as a link: by the type of the
  column, or by the first and last characters of the text, because on SQL Server JSON is
  mostly in `nvarchar` columns. Documents and lists of MongoDB always are.
- A click, Enter or "Open as JSON" in the menu opens it formatted in a tab. Closing that
  tab asks nothing until the text is changed (`Document::copy_of`).
- SQL Server cuts the result of `FOR JSON` into several rows. They are put together.

### Folding JSON

Arrays and objects fold in the JSON of a result, in tabs of the type JSON and in files that
are only shown. Other kinds of text do not. The editor draws the arrows and hides the
lines; `query/folding.rs` finds the brackets without a grammar, and the highlighter of
the editor hands them over.

- Two brackets belong together by what is between them alone, so an edit changes only
  ranges that touch its lines. The editor keeps the others and relies on this. An open
  bracket that is not closed yet does not fold, and what is around it does not either.
- The text stays whole: copying and saving take folded lines along.
- A search opens what hides a match. A click with Shift and Option opens what is folded
  between the two places, so nobody types into lines they cannot see.
- With 4 MB in a release build, finding the ranges takes 6 ms and a typed character
  about 20 ms. While one fold hides hundreds of thousands of lines each frame is slow
  (56 ms for all of 4 MB, 140 ms for 10 MB), because the editor goes through all hidden
  lines. That is in the kit.

### Copying and exporting

`ResultTable::part` returns some or all loaded cells of a result, with the full
values and not what a cell shows. Copying uses only that.

A click selects one cell, and one with Shift all rows up to there, from any cell or
number of a row. The kit has no rows that start at a cell, so `query/row_range.rs`
remembers the row of the last plain click and tells the kit which rows to select. The
rows of "Edit Data" (`query/table_tab/rows.rs`) do the same, and copying takes what was
typed there but not saved. A click with Shift does not edit a cell or open JSON.

An export has all rows. If they are loaded, they are written without the server.
If the row limit was reached, `query/export_all.rs` runs the query again:

- It sends the text and the database of the run, not what the editor holds now,
  on the same session, so temporary tables work. If that session has ended, only
  the loaded rows can be exported, and the user is asked.
- It does so unasked only if `Driver::only_reads` is certain that the script
  changes nothing, and the database does not charge for it. Otherwise the user chooses between running it again, exporting
  the loaded rows, and cancelling. See
  [decision 8](decisions/0008-exporting-all-rows.md).
- `QueryRequest::complete` delivers one result without a row limit. The rows go
  through the event loop of the tab into a bounded channel and to the disk, so a
  slow disk slows down the server and memory stays flat. The table on screen does
  not change.
- Nothing else runs on the session meanwhile. "Cancel" stops the export on the
  server. An error of any batch, a missing result or other columns than before
  end it.

After a query that failed or was cancelled before the limit, the user is asked
whether to export the rows that arrived.

- Documents can also be copied and exported as JSON. For Excel and CSV they pass
  through a temporary file, because a later one can have a new field.
- Rows are copied as tab-separated text. A single cell is copied as it is.
- `query/export.rs` writes to a temporary file in the same folder and then moves
  it into place, so a failure or a cancellation leaves an existing file as it was
  and nothing else behind. Only if the app itself is killed, a file whose name
  starts with `.timora-` can stay.
- CSV has commas, UTF-8 with a byte order mark, which Excel needs, and the names
  in the first row. Excel in a region with a decimal comma, such as Turkey,
  expects semicolons and may show each row in one cell when opening the file with
  a double click. Its import command asks for the separator.
- Excel gets real numbers, dates and booleans, but text where it would lose
  something: more than 15 digits, more than three decimal places of a second, an
  offset, a year before 1900. Text never becomes a formula. A value longer than
  32,767 characters is cut and the user is told.
- After 1,048,576 rows with the names an Excel file continues on another sheet,
  and the user is told. More than 16,384 columns are an error.
- Text such as `=1+1` is written to CSV and the clipboard unchanged, so Excel
  takes it for a formula there.

| Value | Copied | CSV | Excel |
| --- | --- | --- | --- |
| NULL, or a missing field | Nothing | Nothing | Empty cell |
| Nested document or list | Extended JSON | Extended JSON | Extended JSON as text |
| Empty text | Nothing | `""` | Empty cell |
| Binary | `0x00FF` | `0x00FF` | `0x00FF` as text |
| Boolean | `true` | `true` | Boolean |

## Row counts

The explorer shows the server's estimate, marked with `~`. An exact count runs
only when the user asks, and is not part of the contract yet. `RowCount` in `timora-core` keeps the two apart.

| Database | Estimate from |
| --- | --- |
| SQL Server | `sys.partitions` |
| PostgreSQL | `pg_class.reltuples` (`-1` means never analysed) |
| MongoDB | `estimatedDocumentCount` |
| Azure Cosmos DB | None; counting uses request units |
| MySQL | `information_schema.tables` |
| SQLite | No estimate; exact count on request |
