use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs, future,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use gpui_kit::{
    AnyWindowHandle, App, Entity, TestAppContext, Window,
    base::Root,
    px, size,
    test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _},
};
use secrecy::ExposeSecret as _;
use timora_core::{Capabilities, Connection, DriverError, ErrorKind, QueryLanguage};
use timora_drivers::SqlServer;

use super::*;
use crate::workspace::Workspace;

#[path = "../../../timora-drivers/tests/sql_server/container.rs"]
mod container;

/// Longer than the driver waits for a server.
const PATIENCE: Duration = Duration::from_secs(20);

const PASSWORD: &str = "Not-a-real-one-1";

/// Everything the app gets from outside, replaced for tests.
pub struct Setup {
    folder: tempfile::TempDir,
    passwords: Rc<MemoryPasswords>,
    driver: Arc<FakeDriver>,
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

    fn connections_with(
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

    fn file(&self) -> PathBuf {
        self.folder.path().join("connections.json")
    }

    /// What is on disk, as the next start of the app would see it.
    fn saved(&self) -> Vec<SavedConnection> {
        ConnectionFile::at(self.file()).load().unwrap().connections
    }

    fn open(&self, cx: &mut TestAppContext) -> Ui {
        let connections = self.connections(cx);
        Ui::open(connections, cx)
    }
}

#[derive(Default)]
struct MemoryPasswords {
    saved: RefCell<HashMap<ConnectionId, String>>,
    refuse: Cell<bool>,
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

    fn delete(&self, id: ConnectionId, _: &App) -> Task<Result<(), String>> {
        if self.refuse.get() {
            return Task::ready(Err("It is locked.".into()));
        }
        self.saved.borrow_mut().remove(&id);
        Task::ready(Ok(()))
    }
}

/// The host name picks what happens.
#[derive(Default)]
struct FakeDriver {
    /// Attempts to reach the host `silent` that are still waiting.
    waiting: Arc<AtomicUsize>,
}

struct Waiting(Arc<AtomicUsize>);

impl Drop for Waiting {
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
            schemas: true,
            estimated_row_counts: true,
            query_language: QueryLanguage::Sql,
        }
    }

    async fn connect(
        &self,
        options: &ConnectionOptions,
    ) -> Result<Box<dyn Connection>, DriverError> {
        if options.host == "silent" {
            self.waiting.fetch_add(1, Ordering::SeqCst);
            let _waiting = Waiting(Arc::clone(&self.waiting));
            future::pending::<()>().await;
        }
        Err(DriverError::new(ErrorKind::Connect, "No route to host."))
    }
}

/// The app's window, used the way a person does.
struct Ui {
    window: AnyWindowHandle,
}

impl Ui {
    fn open(connections: Entity<Connections>, cx: &mut TestAppContext) -> Self {
        cx.update(gpui_kit::init);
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

    fn with<R>(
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

    fn click(&self, id: &'static str, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| window.click(id, cx));
    }

    fn fill(&self, id: &'static str, text: &str, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| {
            window.click(id, cx);
            window.press("secondary-a", cx);
            window.input(text, cx);
        });
    }

    /// Opens the form and fills in what is required.
    fn fill_form(&self, host: &str, cx: &mut TestAppContext) {
        self.click("add-connection", cx);
        self.fill("connection-host", host, cx);
        self.fill("connection-user", "reader", cx);
        self.fill("connection-password", PASSWORD, cx);
    }

    /// Waits in real time, because answers come from other threads.
    fn wait_until(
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

    fn has(&self, id: &'static str, cx: &mut TestAppContext) -> bool {
        self.with(cx, |window, _| window.try_find(id).is_some())
    }

    fn form_is_open(&self, cx: &mut TestAppContext) -> bool {
        self.has("save-connection", cx)
    }

    /// The names in the explorer.
    fn listed(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.with(cx, |window, _| {
            window
                .find_all_by_role(gpui_kit::Role::ListItem)
                .iter()
                .filter_map(|item| item.label().map(str::to_owned))
                .collect()
        })
    }

    fn click_delete(&self, connection: &SavedConnection, cx: &mut TestAppContext) {
        let id = format!("connection-menu-{}", connection.id);
        self.with(cx, |window, cx| window.click(id, cx));
        // Its only command.
        self.with(cx, |window, cx| window.press("down", cx));
        self.with(cx, |window, cx| window.press("enter", cx));
    }

    /// Answers the question whether to delete.
    fn answer(&self, label: &str, cx: &mut TestAppContext) {
        self.with(cx, |window, cx| {
            let button = window.within("surface").find_by_label(label);
            let center = button.bounds().center();
            window.pointer_move(center, None, cx);
            window.pointer_down(center, gpui_kit::MouseButton::Left, cx);
            window.pointer_up(center, gpui_kit::MouseButton::Left, cx);
        });
    }
}

#[gpui_kit::test]
fn a_connection_is_saved_without_its_password(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);

    ui.fill_form("db.example.com", cx);
    ui.fill("connection-port", "14330", cx);
    ui.fill("connection-database", "sales", cx);
    ui.fill("connection-name", "Sales", cx);
    ui.click("save-connection", cx);

    assert!(!ui.form_is_open(cx), "the form closes");
    assert_eq!(ui.listed(cx), ["Sales"]);
    let [saved] = setup.saved().try_into().unwrap();
    assert_eq!(
        saved,
        SavedConnection {
            id: saved.id,
            name: "Sales".into(),
            kind: DatabaseKind::SqlServer,
            host: "db.example.com".into(),
            port: 14330,
            database: Some("sales".into()),
            user: "reader".into(),
            trust_server_certificate: false,
        }
    );
    assert_eq!(setup.passwords.saved.borrow()[&saved.id], PASSWORD);
    for entry in fs::read_dir(setup.folder.path()).unwrap() {
        let contents = fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!contents.contains(PASSWORD));
    }
}

#[gpui_kit::test]
fn enter_saves_and_the_name_defaults_to_the_server(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);

    ui.fill_form("localhost", cx);
    ui.with(cx, |window, cx| window.press("enter", cx));

    assert_eq!(ui.listed(cx), ["localhost"]);
}

#[gpui_kit::test]
fn an_incomplete_form_is_not_saved_or_tested(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);

    ui.click("add-connection", cx);
    ui.with(cx, |window, _| {
        assert_eq!(window.find("connection-host").focused(), Some(true));
    });
    ui.click("save-connection", cx);
    ui.click("test-connection", cx);
    assert!(ui.form_is_open(cx));
    assert!(ui.has("test-connection", cx), "no test is running");

    ui.fill("connection-host", "localhost", cx);
    ui.fill("connection-user", "reader", cx);
    ui.fill("connection-password", PASSWORD, cx);
    for port in ["0", "65536", "abc"] {
        ui.fill("connection-port", port, cx);
        ui.click("save-connection", cx);
        assert!(ui.form_is_open(cx), "port {port}");
    }
    assert!(setup.saved().is_empty());
    assert!(setup.passwords.saved.borrow().is_empty());
}

#[gpui_kit::test]
fn a_refusing_keychain_is_an_error_and_nothing_is_saved(cx: &mut TestAppContext) {
    let setup = Setup::new();
    setup.passwords.refuse.set(true);
    let ui = setup.open(cx);

    ui.fill_form("localhost", cx);
    ui.click("save-connection", cx);

    assert!(ui.has("connection-error", cx));
    assert!(setup.saved().is_empty());

    setup.passwords.refuse.set(false);
    ui.click("save-connection", cx);
    assert_eq!(ui.listed(cx), ["localhost"], "trying again works");
}

#[gpui_kit::test]
fn a_password_is_removed_when_the_file_cannot_be_written(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    // Works for root too, unlike taking away permissions.
    fs::create_dir(setup.file()).unwrap();

    ui.fill_form("localhost", cx);
    ui.click("save-connection", cx);

    assert!(ui.has("connection-error", cx));
    assert!(ui.listed(cx).is_empty());
    assert!(setup.passwords.saved.borrow().is_empty());
}

#[gpui_kit::test]
fn deleting_asks_first_and_removes_the_password(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    for host in ["first", "second"] {
        ui.fill_form(host, cx);
        ui.click("save-connection", cx);
    }
    let [first, second] = setup.saved().try_into().unwrap();

    ui.click_delete(&first, cx);
    ui.answer("Cancel", cx);
    assert_eq!(ui.listed(cx), ["first", "second"]);

    ui.click_delete(&first, cx);
    ui.answer("Delete", cx);
    assert_eq!(ui.listed(cx), ["second"]);
    assert_eq!(setup.saved(), std::slice::from_ref(&second));
    let passwords = setup.passwords.saved.borrow();
    assert_eq!(passwords.keys().collect::<Vec<_>>(), [&second.id]);
}

#[gpui_kit::test]
fn a_connection_stays_when_its_password_cannot_be_deleted(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    ui.fill_form("localhost", cx);
    ui.click("save-connection", cx);
    let [saved] = setup.saved().try_into().unwrap();

    setup.passwords.refuse.set(true);
    ui.click_delete(&saved, cx);
    ui.answer("Delete", cx);

    assert_eq!(ui.listed(cx), ["localhost"]);
    assert_eq!(setup.saved(), [saved]);
    ui.with(cx, |window, cx| {
        use gpui_kit::component::WindowExt as _;
        assert_eq!(window.notifications(cx).len(), 1, "the user sees why");
    });
}

#[gpui_kit::test]
fn a_damaged_file_is_reported(cx: &mut TestAppContext) {
    let setup = Setup::new();
    fs::write(setup.file(), "not JSON").unwrap();

    let ui = setup.open(cx);

    assert!(ui.has("connections-notice", cx));
    let kept = setup.folder.path().join("connections.damaged.json");
    assert_eq!(fs::read_to_string(kept).unwrap(), "not JSON");
}

#[gpui_kit::test]
fn a_failed_test_shows_why_until_the_form_changes(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);

    ui.fill_form("unreachable", cx);
    ui.click("test-connection", cx);
    ui.wait_until("the test to fail", cx, |window| {
        window.try_find("connection-error").is_some()
    });

    ui.fill("connection-host", "other", cx);
    assert!(!ui.has("connection-error", cx));
    assert!(setup.saved().is_empty(), "testing does not save");
}

#[gpui_kit::test]
fn a_running_test_stops_when_cancelled_or_closed(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    let waiting = |count: usize| {
        let waiting = Arc::clone(&setup.driver.waiting);
        move |_: &mut Window| waiting.load(Ordering::SeqCst) == count
    };

    ui.fill_form("silent", cx);
    ui.click("test-connection", cx);
    ui.wait_until("the test to start", cx, waiting(1));
    ui.click("cancel-test", cx);
    ui.wait_until("the driver to stop", cx, waiting(0));
    assert!(ui.has("test-connection", cx), "it can be tested again");

    ui.click("test-connection", cx);
    ui.wait_until("the test to start again", cx, waiting(1));
    ui.with(cx, |window, cx| window.press("escape", cx));
    ui.wait_until("the driver to stop with the form", cx, |window| {
        waiting(0)(window)
    });
}

/// The whole way from the form to a real server.
#[gpui_kit::test]
fn tests_a_connection_to_sql_server(cx: &mut TestAppContext) {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let Some(server) = tokio.block_on(container::server()) else {
        return;
    };
    let setup = Setup::new();
    let connections = setup.connections_with(Arc::new(SqlServer), cx);
    let ui = Ui::open(connections, cx);
    let expect_error = |title: &'static str, cx: &mut TestAppContext| {
        ui.click("test-connection", cx);
        ui.wait_until(title, cx, |window| {
            window
                .try_find("connection-error")
                .is_some_and(|alert| alert.label() == Some(title))
        });
    };

    ui.fill_form(&server.host, cx);
    ui.fill("connection-port", &server.port.to_string(), cx);
    ui.fill("connection-user", &server.user, cx);
    expect_error("The server’s certificate is not trusted", cx);

    ui.click("connection-trust", cx);
    expect_error("Sign-in failed", cx);

    ui.fill("connection-password", server.password.expose_secret(), cx);
    ui.click("test-connection", cx);
    ui.wait_until("the test to pass", cx, |window| {
        window.find("test-status").label() == Some("Connected")
    });

    // Nothing listens on the reserved port 1.
    ui.fill("connection-port", "1", cx);
    expect_error("Couldn’t reach the server", cx);
}
