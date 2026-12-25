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
    AnyWindowHandle, App, AppContext as _, Entity, SharedString, Task, TestAppContext, Window,
    base::Root,
    px, size,
    test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _},
};
use secrecy::{ExposeSecret as _, SecretString};
use timora_core::{
    Capabilities, Connection, ConnectionOptions, DatabaseKind, Driver, DriverError, DriverRuntime,
    ErrorKind, QueryLanguage, QueryOutput, RowCount, Scope, Table, TableRowCount,
};
use tokio_util::sync::CancellationToken;

use crate::{
    commands,
    connections::{ConnectionFile, ConnectionId, Connections, Passwords, SavedConnection},
    workspace::Workspace,
};

#[path = "../../timora-drivers/tests/sql_server/container.rs"]
pub mod container;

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
        self.connections_with(self.driver.clone(), cx)
    }

    pub fn connections_with(
        &self,
        driver: Arc<dyn Driver>,
        cx: &mut TestAppContext,
    ) -> Entity<Connections> {
        // Answers come from the driver's own threads.
        cx.executor().allow_parking();
        let file = ConnectionFile::at(self.file());
        let passwords = self.passwords.clone();
        let runtime = DriverRuntime::new().unwrap();
        cx.new(|cx| Connections::new(file, passwords, runtime, driver, cx))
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
        Ui::open(connections, cx)
    }
}

#[derive(Default)]
pub struct MemoryPasswords {
    pub saved: RefCell<HashMap<ConnectionId, String>>,
    pub refuse: Cell<bool>,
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
/// Requests are named `databases`, `schemas shop`, `tables shop.dbo` and
/// `counts shop.dbo`.
#[derive(Default)]
pub struct FakeDriver {
    /// Attempts to reach the host `silent` that are still waiting.
    pub waiting: Arc<AtomicUsize>,
    /// Sessions that are open.
    pub sessions: Arc<AtomicUsize>,
    pub without_schemas: bool,
    pub state: Arc<Mutex<FakeState>>,
}

#[derive(Default)]
pub struct FakeState {
    /// Tables with their estimates, by database and schema.
    pub databases: BTreeMap<String, BTreeMap<String, Vec<(String, u64)>>>,
    /// Requests that wait until they are taken out of here or cancelled.
    pub held: HashSet<String>,
    pub failing: HashMap<String, String>,
    /// The next request finds the connection gone.
    pub cut: bool,
    pub asked: Vec<String>,
    pub cancelled: Vec<String>,
    /// The password of the last sign-in.
    pub password: Option<String>,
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
            schemas: !self.without_schemas,
            estimated_row_counts: true,
            query_language: QueryLanguage::Sql,
        }
    }

    async fn connect(
        &self,
        options: &ConnectionOptions,
    ) -> Result<Box<dyn Connection>, DriverError> {
        match options.host.as_str() {
            "silent" => {
                let _waiting = Counted::new(&self.waiting);
                std::future::pending::<()>().await;
            }
            "unreachable" => {
                return Err(DriverError::new(ErrorKind::Connect, "No route to host."));
            }
            _ => {}
        }
        self.state().password = Some(options.password.expose_secret().into());
        Ok(Box::new(FakeConnection {
            state: Arc::clone(&self.state),
            open: true,
            _session: Counted::new(&self.sessions),
        }))
    }
}

struct FakeConnection {
    pub state: Arc<Mutex<FakeState>>,
    open: bool,
    _session: Counted,
}

impl FakeConnection {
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

    fn tables(&self, scope: &Scope) -> Vec<(Table, u64)> {
        let state = self.state.lock().unwrap();
        let schemas = state.databases.get(&scope.database);
        schemas
            .into_iter()
            .flatten()
            .filter(|(schema, _)| scope.schema.as_ref().is_none_or(|wanted| wanted == *schema))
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

fn path(scope: &Scope) -> String {
    match &scope.schema {
        Some(schema) => format!("{}.{schema}", scope.database),
        None => scope.database.clone(),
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
        Ok(self
            .state
            .lock()
            .unwrap()
            .databases
            .keys()
            .cloned()
            .collect())
    }

    async fn list_schemas(
        &mut self,
        database: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, DriverError> {
        self.ask(format!("schemas {database}"), cancel).await?;
        let state = self.state.lock().unwrap();
        let schemas = state.databases.get(database);
        Ok(schemas
            .into_iter()
            .flat_map(BTreeMap::keys)
            .cloned()
            .collect())
    }

    async fn list_tables(
        &mut self,
        scope: &Scope,
        cancel: &CancellationToken,
    ) -> Result<Vec<Table>, DriverError> {
        self.ask(format!("tables {}", path(scope)), cancel).await?;
        Ok(self
            .tables(scope)
            .into_iter()
            .map(|(table, _)| table)
            .collect())
    }

    async fn estimate_row_counts(
        &mut self,
        scope: &Scope,
        cancel: &CancellationToken,
    ) -> Result<Vec<TableRowCount>, DriverError> {
        self.ask(format!("counts {}", path(scope)), cancel).await?;
        let tables = self.tables(scope).into_iter();
        Ok(tables
            .map(|(table, rows)| TableRowCount {
                table,
                rows: RowCount::Estimated(rows),
            })
            .collect())
    }

    async fn run_query(
        &mut self,
        _: &str,
        _: &mut QueryOutput,
        _: &CancellationToken,
    ) -> Result<(), DriverError> {
        Err(DriverError::unsupported("queries"))
    }
}

/// The app's window, used the way a person does.
pub struct Ui {
    window: AnyWindowHandle,
}

impl Ui {
    pub fn open(connections: Entity<Connections>, cx: &mut TestAppContext) -> Self {
        cx.update(gpui_kit::init);
        cx.update(commands::init);
        let window = cx.open_window(size(px(1000.), px(700.)), |window, cx| {
            let workspace = cx.new(|cx| Workspace::new(connections, window, cx));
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

    pub fn click(&self, id: &'static str, cx: &mut TestAppContext) {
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

    /// Picks a command from the menu of a connection.
    pub fn choose(&self, connection: &SavedConnection, command: &str, cx: &mut TestAppContext) {
        let id = SharedString::from(format!("connection-menu-{}", connection.id));
        self.with(cx, |window, cx| window.click(id, cx));
        self.with(cx, |window, cx| {
            let items = window.find_all_by_role(gpui_kit::Role::MenuItem);
            let item = items.iter().find(|item| item.label() == Some(command));
            let center = item.expect(command).bounds().center();
            click_at(center, window, cx);
        });
    }

    /// Answers the question whether to delete.
    pub fn answer(&self, label: &str, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| {
            let button = window.within("surface").find_by_label(label);
            let center = button.bounds().center();
            click_at(center, window, cx);
        });
    }
}

fn labels(window: &Window) -> Vec<String> {
    window
        .find_all_by_role(gpui_kit::Role::TreeItem)
        .iter()
        .filter_map(|item| item.label().map(str::to_owned))
        .collect()
}

fn click_at(position: gpui_kit::Point<gpui_kit::Pixels>, window: &mut Window, cx: &mut App) {
    window.pointer_move(position, None, cx);
    window.pointer_down(position, gpui_kit::MouseButton::Left, cx);
    window.pointer_up(position, gpui_kit::MouseButton::Left, cx);
}
