//! The dialog for adding and editing a connection.

use std::{cell::Cell, path::Path};

use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    PathPromptOptions, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, TestSupportExt as _, Window,
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _,
        alert::Alert,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        dialog::{DialogClose, DialogId},
        form::{Field, Form},
        h_flex,
        input::{Input, InputEvent, InputState},
        notification::Notification,
        radio::{Radio, RadioGroup},
        spinner::Spinner,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use secrecy::{ExposeSecret as _, SecretString};
use timora_core::{Answer, DatabaseKind, DriverError, ErrorKind, EventKind, MongoDbSettings};

use super::{ConnectionId, Connections, Opened, Problem, SavedConnection};

/// Opens the dialog for a new connection, or to change a `saved` one.
pub fn open_form(
    connections: &Entity<Connections>,
    saved: Option<SavedConnection>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let title = match &saved {
        Some(saved) => format!("Edit “{}”", saved.name),
        None => "New connection".into(),
    };
    let form = cx.new(|cx| ConnectionForm::new(connections.clone(), saved, window, cx));
    let footer = cx.new(|cx| Footer::new(form.clone(), cx));
    let first_build = Cell::new(true);
    let dialog = window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, window, cx| {
            if first_build.replace(false) {
                form.read(cx)
                    .host
                    .clone()
                    .update(cx, |host, cx| host.focus(window, cx));
            }
            let submit = form.clone();
            dialog
                .title(title.clone())
                .w(px(560.))
                // A stray click would lose what was typed.
                .overlay_closable(false)
                .on_ok(move |_, window, cx| {
                    submit.update(cx, |form, cx| form.save(window, cx));
                    // The form closes the dialog when the connection is saved.
                    false
                })
                .child(form.clone())
                .footer(footer.clone())
        }
    });
    form.update(cx, |form, _| form.dialog = Some(dialog));
}

struct ConnectionForm {
    connections: Entity<Connections>,
    /// The connection being edited, or `None` for a new one.
    saved: Option<SavedConnection>,
    dialog: Option<DialogId>,
    /// Stays the same for a connection that is saved.
    kind: DatabaseKind,
    host: Entity<InputState>,
    port: Entity<InputState>,
    user: Entity<InputState>,
    password: Entity<InputState>,
    database: Entity<InputState>,
    name: Entity<InputState>,
    trust_server_certificate: bool,
    /// The dialog in which a file is chosen.
    choosing: Option<Task<()>>,
    /// Only for MongoDB, as the next two.
    options: Entity<InputState>,
    srv: bool,
    tls: bool,
    /// How long the text for the server was, to know typing from pasting.
    host_length: usize,
    /// Set by the first Test or Save, so an untouched form shows no errors.
    checked: bool,
    /// What came of a pasted connection string.
    pasted: Option<Pasted>,
    test: Test,
    saving: bool,
    save_error: Option<SharedString>,
    _changes: Vec<Subscription>,
}

/// Says what a pasted connection string did, without repeating any of it.
enum Pasted {
    Filled(Vec<String>),
    Refused(SharedString),
}

/// The last connection test. Replacing one that runs cancels it.
enum Test {
    None,
    /// Owns the session and the request.
    Running {
        _task: Task<()>,
    },
    Passed,
    /// A title and a message.
    Failed(&'static str, SharedString),
}

/// What the form holds once every field is valid.
struct Entry {
    connection: SavedConnection,
    /// `None` to use the one in the keychain.
    password: Option<SecretString>,
}

#[derive(Default)]
struct FieldErrors {
    host: Option<&'static str>,
    port: Option<&'static str>,
    user: Option<&'static str>,
    password: Option<&'static str>,
    options: Option<SharedString>,
}

/// What a password is asked for, and which kinds can do without.
fn needs_user(kind: DatabaseKind) -> bool {
    kind != DatabaseKind::MongoDb && !kind.is_file() && !kind.has_account_key()
}

/// The name of a connection that the user gives none.
fn default_name(kind: DatabaseKind, host: &str) -> String {
    let file = Path::new(host).file_name().filter(|_| kind.is_file());
    file.map_or_else(|| host.into(), |name| name.to_string_lossy().into_owned())
}

impl ConnectionForm {
    fn new(
        connections: Entity<Connections>,
        saved: Option<SavedConnection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let kind = match &saved {
            Some(saved) => saved.kind,
            None => {
                let mut kinds = connections.read(cx).kinds();
                kinds.next().unwrap_or(DatabaseKind::SqlServer)
            }
        };
        let port = match &saved {
            Some(saved) => Some(saved.port),
            None => kind.default_port(),
        };
        let mut input = |value: Option<&str>, placeholder: &'static str| {
            let value = value.unwrap_or_default().to_owned();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(value)
                    .placeholder(placeholder)
            })
        };
        let of_saved = saved.as_ref();
        let host = input(of_saved.map(|saved| &*saved.host), "localhost");
        let port = input(port.map(|port| port.to_string()).as_deref(), "");
        let user = input(of_saved.map(|saved| &*saved.user), "");
        let database = input(
            of_saved.and_then(|saved| saved.database.as_deref()),
            "Server default",
        );
        let options = input(
            of_saved.map(|saved| &*saved.mongodb.options),
            "replicaSet=rs0&authSource=admin",
        );
        // A name that only repeats the server follows it.
        let own_name = of_saved.filter(|saved| saved.name != default_name(kind, &saved.host));
        let name = input(own_name.map(|saved| &*saved.name), "Same as server");
        // The saved password is never read to fill the form.
        let unchanged = if saved.is_some() { "Unchanged" } else { "" };
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(unchanged)
        });
        // A connection string is of no use as the name of a server.
        let paste = cx.subscribe_in(&host, window, |this, host, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                let text = host.read(cx).value();
                let before = std::mem::replace(&mut this.host_length, text.len());
                // An address with a scheme can also be typed, and is complete
                // only at Test or Save.
                let pasted = text.len() > before + 1 && text.contains("://");
                if (pasted || text.contains(';')) && this.fill_from(&text, window, cx) {
                    // Whatever is left of it can contain the password.
                    if matches!(this.pasted, Some(Pasted::Refused(_))) {
                        host.update(cx, |host, cx| host.set_value("", window, cx));
                    }
                }
            }
        });
        let changes = [&host, &port, &user, &password, &database, &options]
            .map(|input| {
                cx.subscribe(input, |this: &mut Self, _, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.forget_test(cx);
                    }
                })
            })
            .into_iter()
            .chain([paste])
            .collect();
        let mut form = Self {
            connections,
            dialog: None,
            kind,
            host_length: host.read(cx).value().len(),
            host,
            port,
            user,
            password,
            database,
            name,
            trust_server_certificate: saved
                .as_ref()
                .is_some_and(|saved| saved.trust_server_certificate),
            choosing: None,
            options,
            srv: saved.as_ref().is_some_and(|saved| saved.mongodb.srv),
            tls: saved.as_ref().is_some_and(|saved| saved.mongodb.tls),
            saved,
            checked: false,
            pasted: None,
            test: Test::None,
            saving: false,
            save_error: None,
            _changes: changes,
        };
        form.set_kind(kind, window, cx);
        form
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        if !text.is_some_and(|text| self.fill_from(&text, window, cx)) {
            let text = "There is no connection string to paste. Copy one first. It starts like \
                        this: Server=…;Database=…, AccountEndpoint=…, mongodb://…, \
                        postgresql://… or mysql://…";
            self.pasted = Some(Pasted::Refused(text.into()));
            cx.notify();
        }
    }

    /// What an empty field means depends on the database.
    fn set_kind(&mut self, kind: DatabaseKind, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind;
        let (user, database) = match kind {
            DatabaseKind::MongoDb => ("No sign-in", "None"),
            DatabaseKind::MySql | DatabaseKind::CosmosDb => ("", "None"),
            _ => ("", "Server default"),
        };
        let (host, name) = match kind {
            _ if kind.is_file() => ("The whole path, or ~/…", "Same as file"),
            DatabaseKind::CosmosDb => ("name.documents.azure.com", "Same as account"),
            _ => ("localhost", "Same as server"),
        };
        for (input, placeholder) in [
            (&self.host, host),
            (&self.user, user),
            (&self.database, database),
            (&self.name, name),
        ] {
            input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx);
            });
        }
    }

    fn choose_kind(&mut self, kind: DatabaseKind, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.kind;
        if before == kind {
            return;
        }
        self.set_kind(kind, window, cx);
        let default = |kind: DatabaseKind| {
            let port = kind.default_port().map(|port| port.to_string());
            port.unwrap_or_default()
        };
        // A port of the user's own stays.
        if self.port.read(cx).value() == default(before) {
            self.port
                .update(cx, |port, cx| port.set_value(default(kind), window, cx));
        }
        self.pasted = None;
        self.forget_test(cx);
    }

    /// Lets the user choose the file of the database.
    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        self.choosing = Some(cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            let _ = this.update_in(cx, |this, window, cx| match chosen {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.first() {
                        let path = path.to_string_lossy().into_owned();
                        this.host
                            .update(cx, |host, cx| host.set_value(path, window, cx));
                        this.forget_test(cx);
                    }
                }
                Ok(Err(error)) => window.push_notification(
                    Notification::error(format!("{error}.")).title("Couldn’t show the open dialog"),
                    cx,
                ),
                // Closed without a choice.
                _ => {}
            });
        }));
    }

    /// Fills the fields from a connection string and keeps nothing else of it.
    /// Says whether the text was one.
    fn fill_from(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((kind, read)) = self.connections.read(cx).connection_string(text) else {
            return false;
        };
        self.forget_test(cx);
        self.save_error = None;
        if self.saved.is_some() && kind != self.kind {
            let text = format!(
                "It is for {kind}, and this connection is for {}. Add a new connection for it.",
                self.kind
            );
            self.pasted = Some(Pasted::Refused(text.into()));
            return true;
        }
        let read = match read {
            Ok(read) => read,
            Err(problem) => {
                self.pasted = Some(Pasted::Refused(problem.into()));
                return true;
            }
        };
        self.set_kind(kind, window, cx);
        let port = read.port.or(kind.default_port());
        let port = port.map(|port| port.to_string()).unwrap_or_default();
        for (input, value) in [
            (&self.host, read.host),
            (&self.port, port),
            (&self.user, read.user.unwrap_or_default()),
            (&self.database, read.database.unwrap_or_default()),
            (&self.options, read.mongodb.options),
        ] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.host_length = self.host.read(cx).value().len();
        self.trust_server_certificate = read.trust_server_certificate;
        (self.srv, self.tls) = (read.mongodb.srv, read.mongodb.tls);
        let has_user = !self.user.read(cx).value().is_empty();
        match read.password {
            Some(password) => self.password.update(cx, |input, cx| {
                input.set_value(password.expose_secret().to_owned(), window, cx);
            }),
            None if has_user || needs_user(kind) || kind.has_account_key() => self
                .password
                .update(cx, |input, cx| input.focus(window, cx)),
            None => {}
        }
        self.pasted = Some(Pasted::Filled(read.notes));
        true
    }

    /// Cancels the test or removes its result, which no longer fits the form.
    fn forget_test(&mut self, cx: &mut Context<Self>) {
        self.test = Test::None;
        cx.notify();
    }

    fn entry(&self, cx: &Context<Self>) -> Result<Entry, FieldErrors> {
        let is_file = self.kind.is_file();
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        // What was typed before a file was chosen as the kind is no longer shown.
        let has_key = self.kind.has_account_key();
        let text_of_server = |input| match is_file {
            true => String::new(),
            false => text(input),
        };
        let typed = text(&self.host);
        let (host, port_of_host) = match typed.is_empty() {
            true if is_file => (Err("Choose a file."), None),
            true if has_key => (Err("Enter the URI of the account."), None),
            true => (Err("Enter a server."), None),
            false => match self.connections.read(cx).server(self.kind, &typed) {
                Ok((host, port)) => (Ok(host), port),
                Err(problem) => (Err(problem), None),
            },
        };
        let port = port_of_host.or_else(|| {
            let port = text(&self.port).parse::<u16>().ok();
            port.filter(|port| *port > 0)
        });
        let port = if is_file { Some(0) } else { port };
        let user = match has_key {
            true => String::new(),
            false => text_of_server(&self.user),
        };
        // Spaces can be part of a password.
        let password = match is_file {
            true => SharedString::default(),
            false => self.password.read(cx).value(),
        };
        let keeps_password = self
            .saved
            .as_ref()
            .is_some_and(SavedConnection::has_password);
        let mongodb = match self.kind {
            DatabaseKind::MongoDb => MongoDbSettings {
                srv: self.srv,
                tls: self.tls,
                options: text(&self.options),
            },
            _ => MongoDbSettings::default(),
        };
        // The name in DNS leads to servers with ports of their own.
        let port = match mongodb.srv {
            true => self.kind.default_port(),
            false => port,
        };
        let host = match host {
            Ok(host) if mongodb.srv && (port_of_host.is_some() || host.contains(',')) => {
                Err("With DNS there is one name and no port.")
            }
            host => host,
        };
        let settings = self
            .connections
            .read(cx)
            .check_settings(self.kind, &mongodb);

        let errors = FieldErrors {
            host: host.as_ref().err().copied(),
            port: port.is_none().then_some("Enter 1 to 65535."),
            user: (user.is_empty() && (needs_user(self.kind) || !password.is_empty() && !has_key))
                .then_some("Enter a user name."),
            // Without a user name that is what is missing, or nobody signs in.
            password: (password.is_empty()
                && !keeps_password
                && (needs_user(self.kind) || has_key || !user.is_empty()))
            .then_some(match has_key {
                true => "Enter a key of the account.",
                false => "Enter a password.",
            }),
            options: settings.err().map(SharedString::from),
        };
        let (Ok(host), Some(port), None, None, None) = (
            host,
            port,
            errors.user,
            errors.password,
            errors.options.as_ref(),
        ) else {
            return Err(errors);
        };
        Ok(Entry {
            connection: SavedConnection {
                id: self
                    .saved
                    .as_ref()
                    .map_or_else(ConnectionId::new, |saved| saved.id),
                name: Some(text(&self.name))
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| default_name(self.kind, &host)),
                kind: self.kind,
                host,
                port,
                database: Some(text_of_server(&self.database))
                    .filter(|database| !database.is_empty()),
                user,
                trust_server_certificate: self.trust_server_certificate && !is_file,
                mongodb,
            },
            password: (!password.is_empty()).then(|| SecretString::from(password.to_string())),
        })
    }

    /// The entry, or `None` after showing what is missing.
    fn check(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entry> {
        self.checked = true;
        self.save_error = None;
        cx.notify();
        let host = self.host.read(cx).value();
        if host.contains("://")
            && self.fill_from(&host, window, cx)
            && matches!(self.pasted, Some(Pasted::Refused(_)))
        {
            self.host
                .update(cx, |host, cx| host.set_value("", window, cx));
            return None;
        }
        let entry = self.entry(cx).ok()?;
        // Shows what `tcp:host,port` was understood as.
        let SavedConnection { host, port, .. } = &entry.connection;
        let port = match self.kind.is_file() {
            true => String::new(),
            false => port.to_string(),
        };
        for (input, value) in [(&self.host, host), (&self.port, &port)] {
            if input.read(cx).value() != value.as_str() {
                input.update(cx, |input, cx| input.set_value(value.clone(), window, cx));
            }
        }
        Some(entry)
    }

    fn start_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.test = Test::None;
        let Some(Entry {
            connection,
            password,
        }) = self.check(window, cx)
        else {
            return;
        };
        let opening = match password {
            Some(password) => {
                let connections = self.connections.read(cx);
                Task::ready(connections.test(connection.kind, connection.options(password)))
            }
            None => self
                .connections
                .update(cx, |connections, cx| connections.open(&connection, cx)),
        };
        let kind = self.kind;
        let task = cx.spawn(async move |this, cx| {
            let result = match opening.await {
                Ok(opened) => answer(opened).await.map_err(|error| describe(kind, &error)),
                Err(Problem { title, message }) => Err((title, message)),
            };
            let _ = this.update(cx, |this, cx| {
                this.test = match result {
                    Ok(()) => Test::Passed,
                    Err((title, message)) => Test::Failed(title, message),
                };
                cx.notify();
            });
        });
        self.test = Test::Running { _task: task };
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(Entry {
            connection,
            password,
        }) = self.check(window, cx)
        else {
            return;
        };
        self.saving = true;
        let save = self
            .connections
            .update(cx, |connections, cx| match &self.saved {
                None => connections.add(connection, password.as_ref(), cx),
                Some(_) => connections.change(connection, password, cx),
            });
        // Detached, so that closing the dialog does not stop it halfway.
        cx.spawn_in(window, async move |this, cx| {
            let Err(error) = save.await else {
                let _ = this.update_in(cx, |this, window, cx| {
                    if let Some(dialog) = this.dialog {
                        window.close_dialog_by_id(dialog, cx);
                    }
                });
                return;
            };
            let shown = this.update(cx, |this, cx| {
                this.saving = false;
                this.save_error = Some(error.clone());
                cx.notify();
            });
            if shown.is_err() {
                let _ = cx.update(|window, cx| {
                    window.push_notification(
                        Notification::error(error).title("Connection not saved"),
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    fn render_fields(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let errors = match self.checked {
            true => self.entry(cx).err().unwrap_or_default(),
            false => FieldErrors::default(),
        };
        let field = |label: &'static str, id: &'static str, input: &Entity<InputState>| {
            Field::new()
                .label(label)
                .child(Input::new(input).id(id).aria_label(label))
        };
        let keeps_password = self
            .saved
            .as_ref()
            .is_some_and(SavedConnection::has_password);
        let is_mongodb = self.kind == DatabaseKind::MongoDb;
        if self.kind.is_file() {
            let path = Input::new(&self.host)
                .id("connection-host")
                .aria_label("File");
            let choose = Button::new("choose-file")
                .outline()
                .label("Choose…")
                .on_click(cx.listener(|this, _, window, cx| this.choose_file(window, cx)));
            return Form::new()
                .child(
                    Field::new()
                        .label("File")
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_1().child(path))
                                .child(choose),
                        )
                        .when_some(errors.host, |field, error| field.error(error)),
                )
                .child(field("Name", "connection-name", &self.name));
        }
        let has_key = self.kind.has_account_key();
        let (server, secret, keeps) = match has_key {
            true => ("Account URI", "Key", "Leave empty to keep the saved key."),
            false => (
                "Server",
                "Password",
                "Leave empty to keep the saved password.",
            ),
        };
        let password = Input::new(&self.password)
            .id("connection-password")
            .aria_label(secret)
            .mask_toggle();
        Form::new()
            .columns(4)
            .child(
                field(server, "connection-host", &self.host)
                    .col_span(if self.uses_dns() { 4 } else { 3 })
                    .when_some(errors.host, |field, error| field.error(error)),
            )
            .when(!self.uses_dns(), |form| {
                form.child(
                    field("Port", "connection-port", &self.port)
                        .when_some(errors.port, |field, error| field.error(error)),
                )
            })
            .when(!has_key, |form| {
                form.child(
                    field("User", "connection-user", &self.user)
                        .col_span(2)
                        .when_some(errors.user, |field, error| field.error(error)),
                )
            })
            .child(
                Field::new()
                    .label(secret)
                    .child(password)
                    .col_span(if has_key { 4 } else { 2 })
                    .when(keeps_password, |field| field.description(keeps))
                    .when_some(errors.password, |field, error| field.error(error)),
            )
            .child(field("Database", "connection-database", &self.database).col_span(2))
            .child(field("Name", "connection-name", &self.name).col_span(2))
            .when(is_mongodb, |form| {
                form.child(
                    field("Options", "connection-options", &self.options)
                        .col_span(4)
                        .map(|field| match errors.options {
                            Some(error) => field.error(error),
                            None => field.description(
                                "As in a connection string. Several servers go into the server \
                                 field with commas between them.",
                            ),
                        }),
                )
                .child(self.render_mongodb_switches(cx))
            })
            // Without TLS there is no certificate.
            .when(!is_mongodb || self.tls, |form| {
                form.child(
                    Field::new()
                        .col_span(4)
                        .description(match self.kind {
                            // Many have no encryption at all, which others always have.
                            DatabaseKind::PostgreSql => {
                                "Skips the identity check and accepts a server without encryption. \
                                 Only for a server and network you trust."
                            }
                            // The library accepts no other certificate without a check.
                            DatabaseKind::CosmosDb => {
                                "Only has an effect for an emulator on this computer."
                            }
                            _ => {
                                "Skips the identity check. Only for a server and network you trust."
                            }
                        })
                        .child(
                            Checkbox::new("connection-trust")
                                .label("Trust server certificate")
                                .checked(self.trust_server_certificate)
                                .on_change(cx.listener(|this, trust, _, cx| {
                                    this.trust_server_certificate = *trust;
                                    this.forget_test(cx);
                                })),
                        ),
                )
            })
    }

    /// The servers are found through DNS.
    fn uses_dns(&self) -> bool {
        self.kind == DatabaseKind::MongoDb && self.srv
    }

    fn render_mongodb_switches(&self, cx: &mut Context<Self>) -> Field {
        Field::new().col_span(4).child(
            h_flex()
                .gap_6()
                .child(
                    Checkbox::new("connection-srv")
                        .label("Find servers through DNS (mongodb+srv)")
                        .checked(self.srv)
                        .on_change(cx.listener(|this, srv, _, cx| {
                            this.srv = *srv;
                            // As in an address that starts with `mongodb+srv`.
                            this.tls |= *srv;
                            this.forget_test(cx);
                        })),
                )
                .child(
                    Checkbox::new("connection-tls")
                        .label("Use TLS")
                        .checked(self.tls)
                        .on_change(cx.listener(|this, tls, _, cx| {
                            this.tls = *tls;
                            this.forget_test(cx);
                        })),
                ),
        )
    }

    /// Only for a new connection. Another database would be another connection.
    fn render_kinds(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let kinds: Vec<_> = self.connections.read(cx).kinds().collect();
        if self.saved.is_some() || kinds.len() < 2 {
            return None;
        }
        let chosen = kinds.iter().position(|kind| *kind == self.kind);
        let radios = kinds.iter().enumerate().map(|(index, kind)| {
            Radio::new(("connection-kind", index)).label(SharedString::from(kind.name()))
        });
        Some(
            RadioGroup::horizontal("connection-kinds")
                .selected_index(chosen)
                .children(radios)
                .on_change(cx.listener(move |this, index: &usize, window, cx| {
                    if let Some(kind) = kinds.get(*index) {
                        this.choose_kind(*kind, window, cx);
                    }
                })),
        )
    }

    fn render_pasted(&self) -> Option<impl IntoElement + use<>> {
        let (alert, title, text) = match self.pasted.as_ref()? {
            Pasted::Filled(notes) if notes.is_empty() => return None,
            Pasted::Filled(notes) => {
                let text = SharedString::from(notes.join(" "));
                let title = "Not everything was taken over";
                (Alert::warning("alert", text.clone()), title, text)
            }
            Pasted::Refused(text) => {
                let title = "Couldn’t use the connection string";
                (Alert::error("alert", text.clone()), title, text.clone())
            }
        };
        Some(
            div()
                .id("connection-string")
                .role(Role::Group)
                .aria_label(format!("{title}. {text}"))
                .test_support()
                .child(alert.title(title)),
        )
    }

    /// A title and a message for what went wrong last.
    fn error(&self) -> Option<(&'static str, SharedString)> {
        if let Some(error) = &self.save_error {
            return Some(("Connection not saved", error.clone()));
        }
        match &self.test {
            Test::Failed(title, message) => Some((title, message.clone())),
            _ => None,
        }
    }
}

/// Waits until the server has accepted the connection, and closes it.
async fn answer((_session, request, mut events): Opened) -> Result<(), DriverError> {
    while let Some(event) = events.recv().await {
        if event.request == request.id()
            && let EventKind::Finished(result) = event.kind
        {
            return match result? {
                Answer::Connected(_) => Ok(()),
                _ => Err(DriverError::connection_lost()),
            };
        }
    }
    Err(DriverError::connection_lost())
}

/// A title, and a message that says what to try.
fn describe(kind: DatabaseKind, error: &DriverError) -> (&'static str, SharedString) {
    let advice = match error.kind {
        ErrorKind::Connect | ErrorKind::Authentication if kind == DatabaseKind::MongoDb => {
            // The driver knows more about the reason and says it already.
            ""
        }
        ErrorKind::Connect if kind.has_account_key() => {
            " Check the URI, your network and the firewall of the account."
        }
        ErrorKind::Authentication if kind.has_account_key() => {
            " Copy it again from Keys in the Azure portal."
        }
        ErrorKind::Connect => " Check the server name, the port and your network.",
        ErrorKind::Authentication => " Check the user name, the password and the database.",
        ErrorKind::Certificate => " If you know this server, turn on “Trust server certificate”.",
        _ => "",
    };
    let Problem { title, message } = Problem::from(error);
    (title, format!("{message}{advice}").into())
}

impl Render for ConnectionForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .pt_2()
            .gap_4()
            .child(
                // Below, because the names take up the whole width.
                v_flex()
                    .items_start()
                    .gap_3()
                    .children(self.render_kinds(cx))
                    .child(
                        Button::new("paste-connection-string")
                            .outline()
                            .small()
                            .label("Paste Connection String")
                            .on_click(cx.listener(|this, _, window, cx| this.paste(window, cx))),
                    ),
            )
            .children(self.render_pasted())
            .child(self.render_fields(cx))
    }
}

/// The part below the fields. It stays visible when a small window makes the
/// fields scroll.
struct Footer {
    form: Entity<ConnectionForm>,
    _changes: Subscription,
}

impl Footer {
    fn new(form: Entity<ConnectionForm>, cx: &mut Context<Self>) -> Self {
        Self {
            _changes: cx.observe(&form, |_, _, cx| cx.notify()),
            form,
        }
    }

    fn render_error(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let (title, message) = self.form.read(cx).error()?;
        Some(
            div()
                .id("connection-error")
                .role(Role::Group)
                .aria_label(title)
                .test_support()
                .child(Alert::error("alert", message).title(title)),
        )
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let form = self.form.read(cx);
        let saving = form.saving;
        let testing = matches!(form.test, Test::Running { .. });
        let passed = matches!(form.test, Test::Passed);
        let status = match form.test {
            Test::Running { .. } => "Connecting",
            Test::Passed => "Connected",
            Test::None | Test::Failed(..) => "",
        };
        h_flex()
            .w_full()
            .gap_2()
            .child(if testing {
                Button::new("cancel-test")
                    .label("Cancel test")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.form.update(cx, |form, cx| form.forget_test(cx));
                    }))
            } else {
                Button::new("test-connection")
                    .label("Test")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.form.update(cx, |form, cx| form.start_test(window, cx));
                    }))
            })
            .child(
                h_flex()
                    .id("test-status")
                    .role(Role::Status)
                    .aria_label(status)
                    .test_support()
                    .flex_1()
                    .gap_1p5()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .when(testing, |this| this.child(Spinner::new().small()))
                    .when(passed, |this| {
                        this.child(
                            Icon::new(IconName::CircleCheck)
                                .small()
                                .text_color(cx.theme().success),
                        )
                    })
                    .child(status),
            )
            .child(div().child(DialogClose::new().trigger(|button| button.label("Cancel"))))
            .child(
                Button::new("save-connection")
                    .primary()
                    .label("Save")
                    .loading(saving)
                    .disabled(saving)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.form.update(cx, |form, cx| form.save(window, cx));
                    })),
            )
    }
}

impl Render for Footer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_4()
            .children(self.render_error(cx))
            .child(self.render_actions(cx))
    }
}
