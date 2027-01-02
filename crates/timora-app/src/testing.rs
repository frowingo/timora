//! What the UI tests share: a fake server, and the window used as a person does.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, SharedString, Task, TestAppContext,
    VisualTestContext, Window,
    base::Root,
    px, size,
    test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _},
};
use secrecy::{ExposeSecret as _, SecretString};
use timora_core::{
    Capabilities, Column, Connection, ConnectionOptions, ConnectionString, DEFAULT_SIZE_LIMIT,
    DatabaseKind, DbObject, Driver, DriverError, DriverRuntime, EditableRows, ErrorKind, Filter,
    Folder, FolderParent, QueryLanguage, QueryOutput, Reach, RowChanges, RowCount, RowsRequest,
    Saved, ServerMessage, Table, TableDesign, TableRowCount, Unconditional, Value, WantedNames,
};
use timora_drivers::{MongoDb, MySql, SqlServer, Sqlite};
use tokio_util::sync::CancellationToken;

use crate::{
    commands,
    connections::{ConnectionFile, ConnectionId, Connections, Passwords, SavedConnection},
    query::{Restored, TabFolder},
    workspace::Workspace,
};

#[path = "../../timora-drivers/tests/sql_server/container.rs"]
pub mod container;
#[path = "../../timora-drivers/tests/cosmos/container.rs"]
pub mod cosmos_container;
#[path = "../../timora-drivers/tests/mongo/container.rs"]
pub mod mongo_container;
#[path = "../../timora-drivers/tests/postgres/container.rs"]
pub mod postgres_container;

/// Longer than the driver waits for a server.
const PATIENCE: Duration = Duration::from_secs(20);

pub const PASSWORD: &str = "Not-a-real-one-1";

/// Everything the app gets from outside, replaced for tests.
pub struct Setup {
    pub folder: tempfile::TempDir,
    pub passwords: Rc<MemoryPasswords>,
    pub driver: Arc<FakeDriver>,
}

impl Setup {
    pub fn new() -> Self {
        Self {
            folder: tempfile::tempdir().unwrap(),
            passwords: Rc::default(),
            driver: Arc::default(),
        }
    }

    pub fn connections(&self, cx: &mut TestAppContext) -> Entity<Connections> {
        self.connections_with(
            vec![
                self.driver.clone(),
                Arc::new(MongoDb),
                Arc::new(Sqlite),
                Arc::new(MySql),
            ],
            cx,
        )
    }

    pub fn connections_with(
        &self,
        drivers: Vec<Arc<dyn Driver>>,
        cx: &mut TestAppContext,
    ) -> Entity<Connections> {
        // Answers come from the driver's own threads.
        cx.executor().allow_parking();
        let file = ConnectionFile::at(self.file());
        let passwords = self.passwords.clone();
        let runtime = DriverRuntime::new().unwrap();
        cx.new(|cx| Connections::new(file, passwords, runtime, drivers, cx))
    }

    /// Where the open tabs are kept.
    pub fn tabs(&self) -> PathBuf {
        self.folder.path().join("tabs")
    }

    /// Where the history and the list of folders are kept.
    pub fn data(&self) -> PathBuf {
        self.folder.path().join("data")
    }

    pub fn file(&self) -> PathBuf {
        self.folder.path().join("connections.json")
    }

    /// What is on disk, as the next start of the app would see it.
    pub fn saved(&self) -> Vec<SavedConnection> {
        ConnectionFile::at(self.file()).load().unwrap().connections
    }

    pub fn open(&self, cx: &mut TestAppContext) -> Ui {
        let connections = self.connections(cx);
        Ui::open_with(
            connections,
            TabFolder::open(Some(self.tabs())),
            Some(self.data()),
            cx,
        )
    }
}

#[derive(Default)]
pub struct MemoryPasswords {
    pub saved: RefCell<HashMap<ConnectionId, String>>,
    pub refuse: Cell<bool>,
    /// How often one was read.
    pub reads: Cell<usize>,
}

impl Passwords for MemoryPasswords {
    fn save(
        &self,
        id: ConnectionId,
        _: &str,
        password: &SecretString,
        _: &App,
    ) -> Task<Result<(), String>> {
        if self.refuse.get() {
            return Task::ready(Err("It is locked.".into()));
        }
        self.saved
            .borrow_mut()
            .insert(id, password.expose_secret().into());
        Task::ready(Ok(()))
    }

    fn load(&self, id: ConnectionId, _: &App) -> Task<Result<Option<SecretString>, String>> {
        self.reads.set(self.reads.get() + 1);
        if self.refuse.get() {
            return Task::ready(Err("It is locked.".into()));
        }
        let password = self.saved.borrow().get(&id).cloned();
        Task::ready(Ok(password.map(SecretString::from)))
    }

    fn delete(&self, id: ConnectionId, _: &App) -> Task<Result<(), String>> {
        if self.refuse.get() {
            return Task::ready(Err("It is locked.".into()));
        }
        self.saved.borrow_mut().remove(&id);
        Task::ready(Ok(()))
    }
}

/// A server in memory. The tests change `state` and see what was asked.
///
/// Its queries are scripts, with one of these commands per line: `columns a,b`,
/// `row 1,NULL`, `rows 5`, `wide 9` for a row of 9 columns, `long text` for a value of which only
/// the start is loaded, `heavy 5` for rows that take a quarter of the memory limit, `print text`, `error text` for one that does not end the query, `fail`, `use shop`, `lose` to end the
/// connection, and `wait` with a name that can be held.
///
/// Requests are named `query` with the text, `use shop`, `databases`, `tables shop` and
/// `counts shop`. A list of other objects is named `shop Views`, or `shop dbo.orders Columns`
/// below a table.
#[derive(Default)]
pub struct FakeDriver {
    /// Attempts to reach the host `silent` that are still waiting.
    pub waiting: Arc<AtomicUsize>,
    /// Sessions that are open.
    pub sessions: Arc<AtomicUsize>,
    pub state: Arc<Mutex<FakeState>>,
}

#[derive(Default)]
pub struct FakeState {
    /// Tables with their estimates, by database and schema.
    pub databases: BTreeMap<String, BTreeMap<String, Vec<(String, u64)>>>,
    /// Database folders other than the tables, and folders below a table.
    pub many_folders: bool,
    /// Names and details, by the name of the request.
    pub objects: HashMap<String, Vec<(&'static str, &'static str)>>,
    /// Requests that wait until they are taken out of here or cancelled.
    pub held: HashSet<String>,
    /// What `rows` and `design` answer.
    pub rows: Option<EditableRows>,
    pub design: Option<TableDesign>,
    /// Every attempt to save, and how the next ends. It ends well without one.
    pub saves: Vec<RowChanges>,
    pub save_ends: Option<Saved>,
    pub failing: HashMap<String, String>,
    /// Like Azure SQL Database: a connection sees only its own database, and
    /// only `master` lists them all. Connecting is then the request
    /// `connect shop`, which can be held and can fail.
    pub separate: bool,
    /// The next request finds the connection gone.
    pub cut: bool,
    /// How often a query ran that changes something.
    pub changes: usize,
    /// The server is gone for new connections as well.
    pub down: bool,
    pub asked: Vec<String>,
    pub cancelled: Vec<String>,
    /// The password of the last sign-in.
    pub password: Option<String>,
    /// The host of the last session.
    pub host: Option<String>,
}

impl FakeDriver {
    pub fn state(&self) -> MutexGuard<'_, FakeState> {
        self.state.lock().unwrap()
    }
}

/// Counts something for as long as it lives.
struct Counted(Arc<AtomicUsize>);

impl Counted {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl Driver for FakeDriver {
    fn kind(&self) -> DatabaseKind {
        DatabaseKind::SqlServer
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            default_schema: Some("dbo"),
            estimated_row_counts: true,
            query_language: QueryLanguage::Sql,
            queries_one_table: false,
            edits_rows: true,
            charges_for_queries: false,
        }
    }

    /// `change` counts how often it ran.
    fn only_reads(&self, query: &str) -> bool {
        !query.contains("change")
    }

    /// These need no server either.
    fn unconditional(&self, query: &str) -> Vec<Unconditional> {
        SqlServer.unconditional(query)
    }

    fn format(&self, query: &str) -> Option<String> {
        SqlServer.format(query)
    }

    fn names_at(&self, query: &str, cursor: usize) -> Option<WantedNames> {
        SqlServer.names_at(query, cursor)
    }

    fn quoted(&self, name: &str) -> String {
        SqlServer.quoted(name)
    }

    fn folders(&self, parent: FolderParent) -> &'static [Folder] {
        match (parent, self.state().many_folders) {
            (FolderParent::Database, true) => &[Folder::Tables, Folder::Views, Folder::Security],
            (FolderParent::Database, false) => &[Folder::Tables],
            (FolderParent::Folder(Folder::Security), _) => &[Folder::Users],
            (FolderParent::ObjectIn(Folder::Tables), true) => &[Folder::Columns, Folder::Keys],
            _ => &[],
        }
    }

    fn browse(&self, table: &Table) -> Option<String> {
        let name = table.label(Some("dbo"));
        Some(format!("columns id\nrow 1\nprint {name}"))
    }

    /// The real one, because it needs no server.
    fn server(&self, text: &str) -> Result<(String, Option<u16>), &'static str> {
        SqlServer.server(text)
    }

    fn connection_string(&self, text: &str) -> Option<Result<ConnectionString, String>> {
        SqlServer.connection_string(text)
    }

    async fn connect(
        &self,
        options: &ConnectionOptions,
    ) -> Result<Box<dyn Connection>, DriverError> {
        let database = options.database.clone().unwrap_or("master".into());
        if self.state().separate {
            let name = format!("connect {database}");
            self.state().asked.push(name.clone());
            let _waiting = Counted::new(&self.waiting);
            while self.state().held.contains(&name) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            if let Some(message) = self.state().failing.get(&name) {
                let message = message.clone();
                return Err(DriverError::new(ErrorKind::Authentication, message));
            }
        }
        match options.host.as_str() {
            "silent" => {
                let _waiting = Counted::new(&self.waiting);
                std::future::pending::<()>().await;
            }
            "unreachable" => {
                return Err(DriverError::new(ErrorKind::Connect, "No route to host."));
            }
            _ if self.state().down => {
                return Err(DriverError::new(ErrorKind::Connect, "The server is down."));
            }
            _ => {}
        }
        self.state().password = Some(options.password.expose_secret().into());
        self.state().host = Some(options.host.clone());
        Ok(Box::new(FakeConnection {
            state: Arc::clone(&self.state),
            open: true,
            database,
            _session: Counted::new(&self.sessions),
        }))
    }
}

struct FakeConnection {
    pub state: Arc<Mutex<FakeState>>,
    open: bool,
    database: String,
    _session: Counted,
}

impl FakeConnection {
    /// What a server says that does not let a connection leave its database.
    fn check(&self, database: &str) -> Result<(), DriverError> {
        match self.state.lock().unwrap().separate && self.database != database {
            true => Err(DriverError::new(ErrorKind::Server, "Not supported.")),
            false => Ok(()),
        }
    }

    async fn ask(&mut self, name: String, cancel: &CancellationToken) -> Result<(), DriverError> {
        self.state.lock().unwrap().asked.push(name.clone());
        loop {
            {
                let mut state = self.state.lock().unwrap();
                if std::mem::take(&mut state.cut) {
                    self.open = false;
                    return Err(DriverError::connection_lost());
                }
                if cancel.is_cancelled() {
                    state.cancelled.push(name);
                    return Err(DriverError::new(ErrorKind::Cancelled, "Cancelled."));
                }
                if !state.held.contains(&name) {
                    return match state.failing.get(&name) {
                        Some(message) => Err(DriverError::new(ErrorKind::Server, message.clone())),
                        None => Ok(()),
                    };
                }
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    fn tables(&self, database: &str) -> Vec<(Table, u64)> {
        let state = self.state.lock().unwrap();
        let schemas = state.databases.get(database);
        schemas
            .into_iter()
            .flatten()
            .flat_map(|(schema, tables)| {
                tables.iter().map(|(name, rows)| {
                    let table = Table {
                        schema: Some(schema.clone()),
                        name: name.clone(),
                    };
                    (table, *rows)
                })
            })
            .collect()
    }
}

fn column(name: &str) -> Column {
    Column {
        name: name.into(),
        type_name: "text".into(),
    }
}

fn value(text: &str) -> Value {
    match (text, text.parse()) {
        ("NULL", _) => Value::Null,
        (_, Ok(number)) => Value::Int(number),
        _ => Value::Text(text.into()),
    }
}

#[async_trait]
impl Connection for FakeConnection {
    fn is_open(&self) -> bool {
        self.open
    }

    async fn list_databases(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError> {
        self.ask("databases".into(), cancel).await?;
        let state = self.state.lock().unwrap();
        let lists_all = !state.separate || self.database == "master";
        let names = state.databases.keys();
        Ok(names
            .filter(|name| lists_all || **name == self.database)
            .cloned()
            .collect())
    }

    async fn list_tables(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Table>, DriverError> {
        self.ask(format!("tables {database}"), cancel).await?;
        self.check(database)?;
        Ok(self
            .tables(database)
            .into_iter()
            .map(|(table, _)| table)
            .collect())
    }

    async fn list_objects(
        &mut self,
        database: &str,
        owner: Option<&Table>,
        folder: Folder,
        cancel: &CancellationToken,
    ) -> Result<Vec<DbObject>, DriverError> {
        let owner = owner.map(|owner| format!("{} ", owner.label(None)));
        let owner = owner.unwrap_or_default();
        let name = format!("{database} {owner}{folder:?}");
        self.ask(name.clone(), cancel).await?;
        self.check(database)?;
        let state = self.state.lock().unwrap();
        let objects = state.objects.get(&name).into_iter().flatten();
        let object = |(name, detail): &(&str, &str)| DbObject {
            schema: None,
            name: (*name).into(),
            detail: (*detail).into(),
        };
        Ok(objects.map(object).collect())
    }

    async fn describe_table(
        &mut self,
        database: &str,
        table: &Table,
        cancel: &CancellationToken,
    ) -> Result<TableDesign, DriverError> {
        let name = format!("design {database} {}", table.label(None));
        self.ask(name, cancel).await?;
        Ok(self.state.lock().unwrap().design.clone().unwrap())
    }

    async fn read_rows(
        &mut self,
        request: &RowsRequest,
        cancel: &CancellationToken,
    ) -> Result<EditableRows, DriverError> {
        let filter = request.filter.as_ref().map(|filter| {
            let Filter {
                column,
                comparison,
                value,
            } = filter;
            format!(" {column} {comparison:?} {value}")
        });
        let (table, limit) = (request.table.label(None), request.limit);
        let filter = filter.unwrap_or_default();
        self.ask(format!("rows {table} {limit}{filter}"), cancel)
            .await?;
        Ok(self.state.lock().unwrap().rows.clone().unwrap())
    }

    async fn save_rows(&mut self, changes: &RowChanges, cancel: &CancellationToken) -> Saved {
        if let Err(error) = self.ask("save".into(), cancel).await {
            return Saved {
                count: 0,
                error: Some(error),
            };
        }
        let mut state = self.state.lock().unwrap();
        state.saves.push(changes.clone());
        state.save_ends.take().unwrap_or(Saved {
            count: changes.changes.len(),
            error: None,
        })
    }

    async fn estimate_row_counts(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<TableRowCount>, DriverError> {
        self.ask(format!("counts {database}"), cancel).await?;
        self.check(database)?;
        let tables = self.tables(database).into_iter();
        Ok(tables
            .map(|(table, rows)| TableRowCount {
                table,
                rows: RowCount::Estimated(rows),
            })
            .collect())
    }

    fn reach(&self) -> Reach {
        match self.state.lock().unwrap().separate {
            false => Reach::Server,
            true => Reach::Database {
                list_from: (self.database != "master").then(|| "master".into()),
            },
        }
    }

    fn current_database(&self) -> Option<&str> {
        Some(&self.database)
    }

    async fn use_database(
        &mut self,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        self.ask(format!("use {name}"), cancel).await?;
        self.check(name)?;
        self.database = name.into();
        Ok(())
    }

    async fn run_query(
        &mut self,
        text: &str,
        output: &mut QueryOutput,
        cancel: &CancellationToken,
    ) -> Result<(), DriverError> {
        self.ask(format!("query {text}"), cancel).await?;
        for (index, line) in text.lines().enumerate() {
            let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
            match command {
                "columns" => {
                    output
                        .start_table(rest.split(',').map(column).collect())
                        .await?
                }
                "row" => output.row(rest.split(',').map(value).collect()).await?,
                "wide" => {
                    let numbers = 0..rest.parse().unwrap();
                    let columns = numbers
                        .clone()
                        .map(|number: i64| column(&number.to_string()));
                    output.start_table(columns.collect()).await?;
                    output.row(numbers.map(Value::Int).collect()).await?;
                }
                "rows" => {
                    for number in 0..rest.parse().unwrap() {
                        output.row(vec![Value::Int(number)]).await?;
                    }
                }
                // A value that is too long, unless all of it is wanted.
                "long" => {
                    let start = Value::Text(rest.into());
                    let value = match output.value_limit() {
                        usize::MAX => Value::Text(format!("{rest} and the end")),
                        _ => Value::Cut {
                            start: Box::new(start),
                            size: 1 << 30,
                        },
                    };
                    output.row(vec![value]).await?;
                }
                "heavy" => {
                    for _ in 0..rest.parse().unwrap() {
                        let text = "x".repeat(DEFAULT_SIZE_LIMIT / 4);
                        output.row(vec![Value::Text(text)]).await?;
                    }
                }
                "print" => {
                    output.message(ServerMessage::info(rest)).await?;
                }
                "error" => {
                    let line = u32::try_from(index + 1).ok();
                    let error = DriverError::new(ErrorKind::Server, rest);
                    output.message(DriverError { line, ..error }.into()).await?;
                }
                "change" => {
                    let mut state = self.state.lock().unwrap();
                    state.changes += 1;
                }
                // Returns another column every time.
                "changes" => {
                    let changes = self.state.lock().unwrap().changes;
                    output
                        .start_table(vec![column(&changes.to_string())])
                        .await?;
                }
                "wait" => {
                    output.flush().await?;
                    self.ask(line.into(), cancel).await?;
                }
                "use" => self.database = rest.into(),
                "lose" => {
                    self.open = false;
                    return Err(DriverError::connection_lost());
                }
                _ => {
                    return Err(DriverError {
                        code: Some(102),
                        line: u32::try_from(index + 1).ok(),
                        ..DriverError::new(ErrorKind::Server, format!("Incorrect: {line}"))
                    });
                }
            }
        }
        Ok(())
    }
}

/// The app's window, used the way a person does.
pub struct Ui {
    window: AnyWindowHandle,
}

impl Ui {
    /// Without a place to keep tabs.
    pub fn open(connections: Entity<Connections>, cx: &mut TestAppContext) -> Self {
        Self::open_with(connections, TabFolder::open(None), None, cx)
    }

    fn open_with(
        connections: Entity<Connections>,
        tabs: (TabFolder, Restored),
        data: Option<PathBuf>,
        cx: &mut TestAppContext,
    ) -> Self {
        cx.update(gpui_kit::init);
        cx.update(commands::init);
        let window = cx.open_window(size(px(1000.), px(700.)), |window, cx| {
            let workspace = cx.new(|cx| Workspace::new(connections, tabs, data, window, cx));
            Root::new(workspace, window, cx)
        });
        let ui = Self {
            window: window.into(),
        };
        cx.run_until_parked();
        ui
    }

    pub fn with<R>(
        &self,
        cx: &mut TestAppContext,
        action: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        let result = cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                action(window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        result
    }

    /// The key is up again before the table has told anybody about the click.
    pub fn shift_click_at(
        &self,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        cx: &mut TestAppContext,
    ) {
        self.with(cx, |window, cx| {
            shift_click_at(position, window, cx);
            hold(gpui_kit::Modifiers::none(), window, cx);
        });
    }

    pub fn hold(&self, modifiers: gpui_kit::Modifiers, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| hold(modifiers, window, cx));
    }

    pub fn click(&self, id: impl Into<gpui_kit::ElementId>, cx: &mut TestAppContext) {
        let id = id.into();
        self.with(cx, |window, cx| window.click(id, cx));
    }

    pub fn fill(&self, id: &'static str, text: &str, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| {
            window.click(id, cx);
            window.press("secondary-a", cx);
            window.input(text, cx);
        });
    }

    /// Opens the form and fills in what is required.
    pub fn fill_form(&self, host: &str, cx: &mut TestAppContext) {
        self.click("add-connection", cx);
        self.fill("connection-host", host, cx);
        self.fill("connection-user", "reader", cx);
        self.fill("connection-password", PASSWORD, cx);
    }

    /// Waits in real time, because answers come from other threads.
    pub fn wait_until(
        &self,
        what: &str,
        cx: &mut TestAppContext,
        mut condition: impl FnMut(&mut Window) -> bool,
    ) {
        let started = Instant::now();
        while !self.with(cx, |window, _| condition(window)) {
            assert!(started.elapsed() < PATIENCE, "timed out: {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn has(&self, id: &'static str, cx: &mut TestAppContext) -> bool {
        self.with(cx, |window, _| window.try_find(id).is_some())
    }

    pub fn form_is_open(&self, cx: &mut TestAppContext) -> bool {
        self.has("save-connection", cx)
    }

    /// The rows of the explorer, as a screen reader names them.
    pub fn rows(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.with(cx, |window, _| labels(window))
    }

    /// Waits until the explorer shows exactly these rows.
    pub fn wait_for_rows(&self, rows: &[&str], cx: &mut TestAppContext) {
        let started = Instant::now();
        loop {
            let shown = self.rows(cx);
            if shown == rows {
                return;
            }
            assert!(
                started.elapsed() < PATIENCE,
                "{shown:?} instead of {rows:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Clicks the row with this name, which expands or collapses it.
    pub fn click_row(&self, name: &str, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| {
            let row = window.find_all_by_role(gpui_kit::Role::TreeItem);
            let row = row.iter().find(|row| {
                let label = row.label().unwrap_or_default();
                label.split(", ").next() == Some(name)
            });
            let center = row.expect(name).bounds().center();
            click_at(center, window, cx);
        });
    }

    /// Expands a database of the explorer and the folder with its tables.
    pub fn open_tables(&self, database: &str, cx: &mut TestAppContext) {
        self.click_row(database, cx);
        self.with(cx, |window, cx| {
            let rows = window.find_all_by_role(gpui_kit::Role::TreeItem);
            let mut rows = rows.iter().skip_while(|row| row.label() != Some(database));
            let folder = rows.nth(1).expect("no folders");
            assert!(matches!(
                folder.label(),
                Some("Tables" | "Collections" | "Containers")
            ));
            let center = folder.bounds().center();
            click_at(center, window, cx);
        });
    }

    /// Picks a command from the menu of a connection.
    pub fn choose(&self, connection: &SavedConnection, command: &str, cx: &mut TestAppContext) {
        let id = SharedString::from(format!("connection-menu-{}", connection.id));
        self.pick(id, command, cx);
    }

    /// Opens a menu and picks one of its items.
    pub fn pick(&self, menu: impl Into<gpui_kit::ElementId>, item: &str, cx: &mut TestAppContext) {
        let menu = menu.into();
        self.with(cx, |window, cx| window.click(menu, cx));
        self.with(cx, |window, cx| {
            let items = window.find_all_by_role(gpui_kit::Role::MenuItem);
            let found = items.iter().find(|found| found.label() == Some(item));
            let center = found.expect(item).bounds().center();
            click_at(center, window, cx);
        });
    }

    pub fn label(&self, id: &'static str, cx: &mut TestAppContext) -> Option<String> {
        self.with(cx, |window, _| {
            let found = window.try_find(id)?;
            found.label().map(str::to_owned)
        })
    }

    /// The title and the text of the question that is open.
    pub fn question(&self, cx: &mut TestAppContext) -> Option<(String, String)> {
        self.with(cx, |window, _| {
            let questions = window.find_all_by_role(gpui_kit::Role::AlertDialog);
            assert!(questions.len() < 2, "one question at a time");
            let question = questions.first()?;
            let text = |text: Option<&str>| text.unwrap_or_default().to_owned();
            Some((text(question.label()), text(question.description())))
        })
    }

    /// Closes the topmost dialog. It gives the focus back when its animation ends.
    pub fn escape(&self, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| window.press("escape", cx));
        self.end_animations(cx);
    }

    fn end_animations(&self, cx: &mut TestAppContext) {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }

    /// What the system does when the user closes the window. Says whether it
    /// may close it now.
    pub fn close_window(&self, cx: &mut TestAppContext) -> bool {
        let closes = VisualTestContext::from_window(self.window, cx).simulate_close();
        cx.run_until_parked();
        if closes {
            self.crash(cx);
        }
        closes
    }

    /// Lets the time pass that Timora waits after a change.
    pub fn wait(&self, cx: &mut TestAppContext) {
        self.end_animations(cx);
    }

    /// Ends the app as the user does.
    pub fn quit(&self, cx: &mut TestAppContext) {
        self.close_window(cx);
        assert!(!self.window_is_open(cx));
        cx.update(|_| ());
    }

    /// Ends the app without a chance to do anything.
    pub fn crash(&self, cx: &mut TestAppContext) {
        self.with(cx, |window, _| window.remove_window());
        // What was in the window goes with the next update.
        cx.update(|_| ());
    }

    pub fn window_is_open(&self, cx: &mut TestAppContext) -> bool {
        cx.windows().contains(&self.window)
    }

    /// Picks a command of the menu bar.
    pub fn command(&self, command: impl gpui_kit::Action, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| {
            window.dispatch_action(command.boxed_clone(), cx);
        });
    }

    /// Answers a question.
    pub fn answer(&self, label: &str, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| {
            let button = window.within("surface").find_by_label(label);
            let center = button.bounds().center();
            click_at(center, window, cx);
        });
        self.end_animations(cx);
    }
}

fn labels(window: &Window) -> Vec<String> {
    window
        .find_all_by_role(gpui_kit::Role::TreeItem)
        .iter()
        .filter_map(|item| item.label().map(str::to_owned))
        .collect()
}

pub fn click_at(position: gpui_kit::Point<gpui_kit::Pixels>, window: &mut Window, cx: &mut App) {
    window.pointer_move(position, None, cx);
    window.pointer_down(position, gpui_kit::MouseButton::Left, cx);
    window.pointer_up(position, gpui_kit::MouseButton::Left, cx);
}

fn shift_click_at(position: gpui_kit::Point<gpui_kit::Pixels>, window: &mut Window, cx: &mut App) {
    let (button, modifiers) = (gpui_kit::MouseButton::Left, gpui_kit::Modifiers::shift());
    window.pointer_move(position, None, cx);
    let down = gpui_kit::MouseDownEvent {
        button,
        position,
        modifiers,
        click_count: 1,
        first_mouse: false,
    };
    window.dispatch_event(gpui_kit::PlatformInput::MouseDown(down), cx);
    let up = gpui_kit::MouseUpEvent {
        button,
        position,
        modifiers,
        click_count: 1,
    };
    window.dispatch_event(gpui_kit::PlatformInput::MouseUp(up), cx);
}

fn hold(modifiers: gpui_kit::Modifiers, window: &mut Window, cx: &mut App) {
    let change = gpui_kit::ModifiersChangedEvent {
        modifiers,
        capslock: Default::default(),
    };
    window.dispatch_event(gpui_kit::PlatformInput::ModifiersChanged(change), cx);
}
