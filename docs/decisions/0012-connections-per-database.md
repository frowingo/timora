# 12. A connection for each database on Azure SQL Database

Date: 2026-12-25. Status: accepted.

**Decision.** Where one connection cannot look into other databases, the
explorer opens one for each database the user opens, and a query tab opens a new
session when the user chooses another database. Everywhere else nothing changes:
one connection for the explorer, and `USE` in a tab.

**Why.** Azure SQL Database refuses `USE` and names such as
`[other].sys.tables`. `HAS_DBACCESS` does not answer for other databases either,
so Timora used to list only `master`. Now it lists all of them there, and
opening one shows whether the user may.

- The driver recognises it by `SERVERPROPERTY('EngineEdition') = 5`. The address
  does not tell, because a server can have a name of its own. Azure SQL Managed
  Instance has another number and works like any SQL Server.
- The interface learns it as `Reach`, not as "Azure", because PostgreSQL has the
  same limit.
- `master` knows all databases, others only themselves. Without the right to open
  `master`, or with a user of a single database, that database still works. It
  then has to be entered in the connection.

**Why connections close after a minute.** An open connection keeps a serverless
database from pausing, which costs money, and Azure limits their number. Closing
them at once would mean signing in again for every schema.

**Cost.** Each connection reads the password from the keychain and signs in
again. Choosing another database in a tab ends its temporary tables and open
transactions; the tab says so. The first connection of the explorer and the
sessions of tabs stay open until the user closes them, so they do keep their
database awake.

**Not verified.** No Azure server was available. The behaviour above comes from
Microsoft's documentation and is tested with fake servers.

**Revisit if** a real server behaves differently, or users have so many
databases open that signing in takes too long.
