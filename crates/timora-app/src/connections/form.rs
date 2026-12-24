//! The dialog for adding a connection.

use std::cell::Cell;

use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window,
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
        spinner::Spinner,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use secrecy::SecretString;
use timora_core::{
    Answer, ConnectionOptions, DriverError, ErrorKind, EventKind, RequestHandle, Session,
};

use super::{ConnectionId, Connections, SavedConnection};

/// Opens the dialog for a new connection.
pub fn open_form(connections: &Entity<Connections>, window: &mut Window, cx: &mut gpui_kit::App) {
    let form = cx.new(|cx| ConnectionForm::new(connections.clone(), window, cx));
    let footer = cx.new(|cx| Footer::new(form.clone(), cx));
    let title = format!("New {} connection", connections.read(cx).kind());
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
    dialog: Option<DialogId>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    user: Entity<InputState>,
    password: Entity<InputState>,
    database: Entity<InputState>,
    name: Entity<InputState>,
    trust_server_certificate: bool,
    /// Set by the first Test or Save, so an untouched form shows no errors.
    checked: bool,
    test: Test,
    saving: bool,
    save_error: Option<SharedString>,
    _changes: Vec<Subscription>,
}

/// The last connection test. Replacing one that runs cancels it.
enum Test {
    None,
    Running {
        _session: Session,
        _request: RequestHandle,
        _answer: Task<()>,
    },
    Passed,
    Failed(DriverError),
}

/// What the form holds once every field is valid.
struct Entry {
    connection: SavedConnection,
    password: SecretString,
}

#[derive(Default)]
struct FieldErrors {
    host: Option<&'static str>,
    port: Option<&'static str>,
    user: Option<&'static str>,
    password: Option<&'static str>,
}

impl ConnectionForm {
    fn new(connections: Entity<Connections>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let default_port = connections.read(cx).kind().default_port();
        let host = cx.new(|cx| InputState::new(window, cx).placeholder("localhost"));
        let port = cx.new(|cx| {
            InputState::new(window, cx).default_value(
                default_port
                    .map(|port| port.to_string())
                    .unwrap_or_default(),
            )
        });
        let user = cx.new(|cx| InputState::new(window, cx));
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let database = cx.new(|cx| InputState::new(window, cx).placeholder("Server default"));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Same as server"));
        let changes = [&host, &port, &user, &password, &database]
            .map(|input| {
                cx.subscribe(input, |this: &mut Self, _, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.forget_test(cx);
                    }
                })
            })
            .into();
        Self {
            connections,
            dialog: None,
            host,
            port,
            user,
            password,
            database,
            name,
            trust_server_certificate: false,
            checked: false,
            test: Test::None,
            saving: false,
            save_error: None,
            _changes: changes,
        }
    }

    /// Cancels the test or removes its result, which no longer fits the form.
    fn forget_test(&mut self, cx: &mut Context<Self>) {
        self.test = Test::None;
        cx.notify();
    }

    fn entry(&self, cx: &Context<Self>) -> Result<Entry, FieldErrors> {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let host = text(&self.host);
        let port = text(&self.port)
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0);
        let user = text(&self.user);
        // Spaces can be part of a password.
        let password = self.password.read(cx).value();

        let errors = FieldErrors {
            host: host.is_empty().then_some("Enter a server."),
            port: port.is_none().then_some("Enter 1 to 65535."),
            user: user.is_empty().then_some("Enter a user name."),
            password: password.is_empty().then_some("Enter a password."),
        };
        let (None, Some(port), None, None) = (errors.host, port, errors.user, errors.password)
        else {
            return Err(errors);
        };
        Ok(Entry {
            connection: SavedConnection {
                id: ConnectionId::new(),
                name: Some(text(&self.name))
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| host.clone()),
                kind: self.connections.read(cx).kind(),
                host,
                port,
                database: Some(text(&self.database)).filter(|database| !database.is_empty()),
                user,
                trust_server_certificate: self.trust_server_certificate,
            },
            password: SecretString::from(password.to_string()),
        })
    }

    /// The entry, or `None` after showing what is missing.
    fn check(&mut self, cx: &mut Context<Self>) -> Option<Entry> {
        self.checked = true;
        self.save_error = None;
        cx.notify();
        self.entry(cx).ok()
    }

    fn start_test(&mut self, cx: &mut Context<Self>) {
        self.test = Test::None;
        let Some(Entry {
            connection,
            password,
        }) = self.check(cx)
        else {
            return;
        };
        let options = ConnectionOptions {
            host: connection.host,
            port: connection.port,
            database: connection.database,
            user: connection.user,
            password,
            trust_server_certificate: connection.trust_server_certificate,
        };
        let (session, request, mut events) = self.connections.read(cx).test(options);
        let id = request.id();
        let answer = cx.spawn(async move |this, cx| {
            let result = loop {
                match events.recv().await {
                    Some(event) if event.request == id => {
                        if let EventKind::Finished(result) = event.kind {
                            break result;
                        }
                    }
                    Some(_) => {}
                    None => break Err(DriverError::connection_lost()),
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.test = match result {
                    Ok(Answer::Connected) => Test::Passed,
                    Ok(_) => Test::Failed(DriverError::connection_lost()),
                    Err(error) => Test::Failed(error),
                };
                cx.notify();
            });
        });
        self.test = Test::Running {
            _session: session,
            _request: request,
            _answer: answer,
        };
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(Entry {
            connection,
            password,
        }) = self.check(cx)
        else {
            return;
        };
        self.saving = true;
        let save = self.connections.update(cx, |connections, cx| {
            connections.add(connection, &password, cx)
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
        let password = Input::new(&self.password)
            .id("connection-password")
            .aria_label("Password")
            .mask_toggle();
        Form::new()
            .columns(4)
            .child(
                field("Server", "connection-host", &self.host)
                    .col_span(3)
                    .when_some(errors.host, |field, error| field.error(error)),
            )
            .child(
                field("Port", "connection-port", &self.port)
                    .when_some(errors.port, |field, error| field.error(error)),
            )
            .child(
                field("User", "connection-user", &self.user)
                    .col_span(2)
                    .when_some(errors.user, |field, error| field.error(error)),
            )
            .child(
                Field::new()
                    .label("Password")
                    .child(password)
                    .col_span(2)
                    .when_some(errors.password, |field, error| field.error(error)),
            )
            .child(field("Database", "connection-database", &self.database).col_span(2))
            .child(field("Name", "connection-name", &self.name).col_span(2))
            .child(
                Field::new()
                    .col_span(4)
                    .description(
                        "Skips the identity check. Only for a server and network you trust.",
                    )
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
    }

    /// A title and a message for what went wrong last.
    fn error(&self) -> Option<(&'static str, SharedString)> {
        if let Some(error) = &self.save_error {
            return Some(("Connection not saved", error.clone()));
        }
        let Test::Failed(error) = &self.test else {
            return None;
        };
        let (title, advice) = match error.kind {
            ErrorKind::Connect => (
                "Couldn’t reach the server",
                "Check the server name, the port and your network.",
            ),
            ErrorKind::Authentication => ("Sign-in failed", "Check the user name and password."),
            ErrorKind::Certificate => (
                "The server’s certificate is not trusted",
                "If you know this server, turn on “Trust server certificate”.",
            ),
            _ => ("The test failed", ""),
        };
        let end = match error.message.ends_with('.') {
            true => "",
            false => ".",
        };
        let message = format!("{}{end} {advice}", error.message);
        Some((title, message.trim_end().to_owned().into()))
    }
}

impl Render for ConnectionForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_fields(cx)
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
            Test::None | Test::Failed(_) => "",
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
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.form.update(cx, |form, cx| form.start_test(cx));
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
