//! One query: its text, the session it runs on and its output.

use std::sync::Arc;

use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, TestSupportExt as _, WeakEntity, Window,
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
        alert::Alert,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Editor, EditorState, InputEvent, Paste},
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
        resizable::{resizable_panel, v_resizable},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, relative, rems,
};
use timora_core::{
    Answer, DatabaseKind, Driver, DriverError, ErrorKind, Event, EventKind, QueryEvent,
    QueryLanguage, QueryRequest, Reach, RequestHandle, ServerMessage, Session,
};

use super::{
    CancelQuery, Place, RunQuery,
    columns::Columns,
    confirm::ask,
    container::Containers,
    document::Document,
    export_all::{FullExport, Sent},
    folding, highlight,
    kind::Kind,
    output::{ExportAll, Hint, Output, Phase, ShowJson},
};
use crate::{
    connections::{AddConnection, ConnectionId, Connections, Problem, SavedConnection},
    history::PastQuery,
    icons,
};

pub struct QueryTab {
    /// Never reused, so it identifies the tab after others are closed.
    number: usize,
    /// What it is called while it has no file: a word and the lowest number that
    /// was free.
    pub(super) named: Option<(&'static str, usize)>,
    pub(super) editor: Entity<EditorState>,
    columns: Columns,
    pub(super) document: Document,
    pub(super) output: Entity<Output>,
    pub(super) connections: Entity<Connections>,
    pub(super) target: Option<Target>,
    /// The databases of the server, once they are known.
    databases: Vec<SharedString>,
    pub(super) containers: Option<Containers>,
    /// Open from the first run, or from choosing a connection, until the tab
    /// closes. Temporary tables and transactions live as long.
    pub(super) link: Option<Link>,
    run: Option<Run>,
    /// What the shown results came from, while its session is open.
    sent: Option<Sent>,
    /// Uses the session, so nothing else can run.
    pub(super) export: Option<FullExport>,
    pub(super) notice: Option<Notice>,
    hides_results: bool,
    _changes: [Subscription; 6],
}

/// What concerns more than the tab.
pub enum TabEvent {
    /// A query starts.
    Ran(PastQuery),
    /// The user wants to see this JSON in another tab.
    ShowJson(String),
}

impl EventEmitter<TabEvent> for QueryTab {}

/// Where the query runs.
#[derive(Clone)]
pub(super) struct Target {
    /// The details that the open session uses, or that the next one will use.
    /// They differ from the saved ones if those changed under an open session.
    pub connection: SavedConnection,
    /// `None` until the server has said which one it uses.
    pub database: Option<SharedString>,
    /// The one that queries are for, if they do not name it themselves.
    pub table: Option<SharedString>,
}

/// What another tab takes over from this one.
#[derive(Clone, Default)]
pub struct Origin {
    target: Option<Target>,
    databases: Vec<SharedString>,
}

impl Origin {
    pub fn of(connection: SavedConnection, database: SharedString) -> Self {
        Self {
            target: Some(Target {
                connection,
                database: Some(database),
                table: None,
            }),
            databases: Vec::new(),
        }
    }
}

/// The session of a tab, or the attempt to open one. Dropping it closes the
/// connection and drops every late answer.
pub(super) struct Link {
    /// `None` while the password is being read.
    pub(super) session: Option<Session>,
    connecting: Option<RequestHandle>,
    pub(super) connected: bool,
    reach: Reach,
    listing: Option<Listing>,
    /// The change to another database. No query may start before it is done.
    switching: Option<RequestHandle>,
    /// The session with state of the user that it takes the place of.
    replaces: Option<Replaced>,
    /// A query has been sent on it.
    used: bool,
    _events: Task<()>,
}

/// The list of databases being loaded. Dropping it cancels the request.
enum Listing {
    Here(RequestHandle),
    /// On a connection that exists only for this.
    Elsewhere {
        _task: Task<()>,
    },
}

/// Why the session before this one ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Replaced {
    Lost,
    /// The user chose another database, which needs another session here.
    Left,
}

impl Replaced {
    /// For when there is no new session.
    fn gone(self, has_state: bool) -> &'static str {
        match self {
            _ if !has_state => "The last connection was lost.",
            Self::Lost => {
                "The last session was lost. Its temporary tables and open transactions are gone."
            }
            Self::Left => {
                "The session on the last database has ended. Its temporary tables and open \
                 transactions are gone."
            }
        }
    }

    fn replaced(self, has_state: bool) -> &'static str {
        match self {
            _ if !has_state => "The connection was lost and opened again.",
            Self::Lost => {
                "The connection was lost and opened again. Temporary tables and open transactions \
                 are gone."
            }
            Self::Left => {
                "On this server each database needs its own session. The last one has ended, with \
                 its temporary tables and open transactions."
            }
        }
    }
}

struct Run {
    text: String,
    /// Lines of the editor above `text`.
    lines_above: u32,
    /// `None` until there is a session.
    request: Option<RequestHandle>,
    cancelling: bool,
}

/// Something about the session or the choice, not about the result of a run.
pub(super) enum Notice {
    Hint(SharedString),
    /// The session ended and its state is gone.
    Reset(&'static str),
    Problem(Problem),
}

impl QueryTab {
    /// Takes over the connection and the database of another tab. It gets a
    /// session of its own when it is needed.
    pub fn new(
        number: usize,
        from: Origin,
        connections: Entity<Connections>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Origin { target, databases } = from;
        let output = cx.new(|_| Output::new());
        let export_all = cx.subscribe_in(&output, window, |this, _, event, window, cx| {
            let ExportAll(what) = event;
            this.export_all(what.clone(), window, cx);
        });
        let show_json = cx.subscribe(&output, |this, _, ShowJson(json), cx| match json {
            Ok(json) => cx.emit(TabEvent::ShowJson(json.clone())),
            Err(why) => {
                this.notice = Some(Notice::Hint(why.clone()));
                cx.notify();
            }
        });
        let hint = cx.subscribe(&output, |this, _, Hint(text), cx| {
            this.notice = Some(Notice::Hint(text.clone()));
            cx.notify();
        });
        let follow = cx.observe(&connections, |this, _, cx| this.follow_connections(cx));
        let highlighting = {
            let connections = connections.read(cx);
            highlight::factory(
                Kind::default(),
                connections.highlighter(None, QueryLanguage::Sql),
            )
        };
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .line_number(true)
                // Only JSON has parts that fold, see `set_kind`.
                .folding(false);
            editor.set_highlighter_factory(highlighting, cx);
            folding::show_dots(&mut editor, cx);
            editor
        });
        let typing = cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.text_changed(window, cx);
                }
            },
        );
        let search = folding::open_matches(&editor, cx);
        let mut tab = Self {
            number,
            named: None,
            editor,
            columns: Columns::default(),
            document: Document::new(),
            output,
            target,
            databases,
            containers: None,
            link: None,
            run: None,
            sent: None,
            export: None,
            notice: None,
            hides_results: false,
            _changes: [export_all, show_json, hint, follow, typing, search],
            connections,
        };
        // The other tab may still use details from before a change.
        tab.follow_connections(cx);
        if tab.target.is_none() {
            // It never had the connection that is gone.
            tab.notice = None;
        }
        tab.set_kind(tab.query_kind(), window, cx);
        tab
    }

    /// Shows this query on this connection and runs it.
    pub fn start(
        &mut self,
        target: Target,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_connection();
        self.target = Some(target);
        self.set_text(text, window, cx);
        self.set_kind(self.query_kind(), window, cx);
        self.run(window, cx);
    }

    /// Shows a query that ran before. It does not run: it could change data.
    pub fn show_query(&mut self, query: PastQuery, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_connection();
        self.notice = None;
        match self.saved(query.connection, cx) {
            Some(connection) => {
                let database = query.database.map(SharedString::from);
                self.target = Some(Target {
                    connection,
                    database,
                    table: query.table.map(SharedString::from),
                });
            }
            None => {
                self.notice = Some(Notice::Hint(
                    "The connection of this query was deleted. Choose another one to run it."
                        .into(),
                ));
            }
        }
        self.set_text(query.text, window, cx);
        self.document.has_run();
        self.document
            .is_copy_of(self.editor.read(cx).text().clone());
        self.set_kind(Kind::of_database(query.kind), window, cx);
        cx.notify();
    }

    /// Only for a tab where nothing runs.
    pub(super) fn leave_connection(&mut self) {
        self.link = None;
        self.sent = None;
        self.target = None;
        self.databases.clear();
        self.containers = None;
    }

    /// A session has something of its own that ends with it.
    fn has_state(&self) -> bool {
        let target = self.target.as_ref();
        target.is_none_or(|target| !target.connection.kind.has_documents())
    }

    pub fn origin(&self) -> Origin {
        Origin {
            target: self.target.clone(),
            databases: self.databases.clone(),
        }
    }

    pub fn number(&self) -> usize {
        self.number
    }

    pub fn title(&self) -> SharedString {
        self.document.name().unwrap_or_else(|| match self.named {
            Some((word, number)) => format!("{word} {number}").into(),
            None => self.document.kind.untitled().into(),
        })
    }

    /// Whether it has this query, on the same connection and database.
    pub fn shows(&self, query: &PastQuery, cx: &App) -> bool {
        let text = self.editor.read(cx).text();
        let same_place = |target: &Target| {
            target.connection.id == query.connection
                && target.database.as_deref() == query.database.as_deref()
                && target.table.as_deref() == query.table.as_deref()
        };
        self.target.as_ref().is_some_and(same_place)
            && text.len() == query.text.len()
            && *text == query.text.as_str()
    }

    pub fn has_file(&self) -> bool {
        self.document.path().is_some()
    }

    /// Nothing would be missed if another tab took its place.
    pub fn is_untouched(&self, cx: &App) -> bool {
        !self.has_file()
            && self.editor.read(cx).text().len() == 0
            && !self.is_running()
            && self.output.read(cx).is_empty()
    }

    pub fn is_running(&self) -> bool {
        self.run.is_some() || self.export.is_some()
    }

    /// What the shown results came from, if its session is still open.
    pub(super) fn sent(&self) -> Option<Sent> {
        let connected = self.link.as_ref().is_some_and(|link| link.connected);
        self.sent.clone().filter(|_| connected)
    }

    /// The connection it has an open session on, as that session uses it.
    pub fn connected(&self) -> Option<&SavedConnection> {
        let open = self.link.as_ref().is_some_and(|link| link.connected);
        self.target
            .as_ref()
            .filter(|_| open)
            .map(|target| &target.connection)
    }

    /// Where it runs, or will run.
    pub fn place(&self) -> Option<Place> {
        let target = self.target.as_ref()?;
        Some(Place {
            connection: SharedString::from(&target.connection.name),
            database: target.database.clone(),
            connected: self.connected().is_some(),
        })
    }

    /// `None` for a text that cannot run.
    pub fn query_output(&self) -> Option<Entity<Output>> {
        let is_query = self.document.kind.is_query();
        is_query.then(|| self.output.clone())
    }

    /// `None` for a text that cannot run.
    pub fn shows_results(&self) -> Option<bool> {
        let is_query = self.document.kind.is_query();
        is_query.then_some(!self.hides_results)
    }

    pub fn toggle_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hides_results = !self.hides_results;
        if self.hides_results {
            // Shortcuts do nothing while something hidden has the focus.
            self.focus(window, cx);
        }
        cx.notify();
    }

    pub fn has_text(&self, cx: &App) -> bool {
        let text = self.editor.read(cx).text();
        text.chars().any(|character| !character.is_whitespace())
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.document.view {
            Some(view) => view.focus_handle(cx).focus(window, cx),
            None => self.editor.focus_handle(cx).focus(window, cx),
        }
    }

    #[cfg(test)]
    pub fn text(&self, cx: &App) -> SharedString {
        self.editor.read(cx).value()
    }

    /// Runs the selected text, or all of it if nothing is selected.
    pub fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A question about the last run may still be open.
        if !self.can_start() || window.has_active_dialog(cx) {
            return;
        }
        if !self.document.kind.is_query() {
            self.notice = Some(Notice::Hint(
                "Only a query can run. If this is a query, change its type at the top right."
                    .into(),
            ));
            cx.notify();
            return;
        }
        let (text, lines_above) = self.text_to_run(cx);
        let hint = match &self.target {
            None => Some("Choose a connection to run this query on."),
            Some(_) if text.trim().is_empty() => Some("There is no query to run."),
            Some(target) if target.table.is_none() && self.needs_container(cx) => {
                Some("Choose a container to run this query on.")
            }
            Some(_) => None,
        };
        if let Some(hint) = hint {
            self.notice = Some(Notice::Hint(hint.into()));
            cx.notify();
            return;
        }
        let kind = self.target.as_ref().map(|target| target.connection.kind);
        let changes = kind.map(|kind| self.connections.read(cx).unconditional(kind, &text));
        match changes {
            Some(changes) if !changes.is_empty() => {
                ask(&changes, (text, lines_above), window, cx);
            }
            _ => self.run_text(text, lines_above, window, cx),
        }
    }

    /// Runs what the user was asked about, unless something else began meanwhile.
    pub(super) fn run_confirmed(
        &mut self,
        text: String,
        lines_above: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.can_start() && self.target.is_some() {
            self.run_text(text, lines_above, window, cx);
        }
    }

    /// Runs a text that there is nothing more to ask about.
    fn run_text(
        &mut self,
        text: String,
        lines_above: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = &self.target {
            let database = target.database.as_ref().map(ToString::to_string);
            let table = target.table.as_ref().map(ToString::to_string);
            cx.emit(TabEvent::Ran(PastQuery::new(
                text.clone(),
                &target.connection,
                database,
                table,
            )));
        }
        self.document.has_run();
        // What it says could be an error.
        self.hides_results = false;
        let connected = self.link.as_ref().is_some_and(|link| link.connected);
        // While a lost session is being replaced, the user must still see that.
        if connected || self.link.is_none() {
            self.notice = None;
        }
        self.output.update(cx, |output, cx| {
            let phase = match connected {
                true => Phase::Running,
                false => Phase::Connecting,
            };
            output.start(phase, cx);
        });
        self.sent = connected.then(|| self.sending(text.clone()));
        self.run = Some(Run {
            text,
            lines_above,
            request: None,
            cancelling: false,
        });
        if self.link.is_none() {
            self.connect(None, window, cx);
        } else {
            self.send();
        }
        cx.notify();
    }

    fn can_start(&self) -> bool {
        let switching = |link: &Link| link.switching.is_some();
        !self.is_running() && !self.link.as_ref().is_some_and(switching)
    }

    fn sending(&self, text: String) -> Sent {
        let target = self.target.as_ref();
        let database = target.and_then(|target| target.database.as_ref());
        let table = target.and_then(|target| target.table.as_ref());
        Sent {
            kind: target.map_or(DatabaseKind::SqlServer, |target| target.connection.kind),
            text,
            database: database.map(ToString::to_string),
            table: table.map(ToString::to_string),
        }
    }

    /// Asks the server to stop. The run ends when it confirms.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        self.cancel_export(cx);
        let Some(run) = &mut self.run else {
            return;
        };
        let connected = self.link.as_ref().is_some_and(|link| link.connected);
        match &run.request {
            Some(request) if connected => {
                request.cancel();
                run.cancelling = true;
                self.output
                    .update(cx, |output, cx| output.set_phase(Phase::Cancelling, cx));
            }
            // The server has not seen the query, so there is nothing to wait for.
            _ => {
                if let Some(replaced) = self.link.take().and_then(|link| link.replaces) {
                    self.notice = Some(Notice::Reset(replaced.gone(self.has_state())));
                }
                self.adopt_details(cx);
                self.finish(Err(DriverError::cancelled()), cx);
            }
        }
        cx.notify();
    }

    /// What is needed to offer names of tables and columns: who knows the language, the
    /// connection and the database.
    pub(super) fn names_for(
        &self,
        cx: &App,
    ) -> Option<(Arc<dyn Driver>, SavedConnection, Option<String>)> {
        let target = self.target.as_ref()?;
        let language = self.document.kind.language()?;
        let connections = self.connections.read(cx);
        let driver = connections.language(Some(target.connection.kind), language)?;
        let database = target.database.as_ref().map(ToString::to_string);
        Some((Arc::clone(driver), target.connection.clone(), database))
    }

    fn text_to_run(&self, cx: &App) -> (String, u32) {
        let editor = self.editor.read(cx);
        let text = editor.value();
        let selection = editor.selected_range();
        match text.get(selection.clone()) {
            Some(selected) if !selected.is_empty() => {
                let above = text.get(..selection.start).unwrap_or_default();
                let lines = above.matches('\n').count();
                (selected.to_owned(), u32::try_from(lines).unwrap_or(0))
            }
            _ => (text.to_string(), 0),
        }
    }

    fn saved(&self, id: ConnectionId, cx: &App) -> Option<SavedConnection> {
        let connections = self.connections.read(cx).list()?;
        connections
            .iter()
            .find(|connection| connection.id == id)
            .cloned()
    }

    /// The saved details, if the open session leads somewhere else.
    fn changed(&self, cx: &App) -> Option<SavedConnection> {
        let target = self.target.as_ref().filter(|_| self.link.is_some())?;
        self.saved(target.connection.id, cx)
            .filter(|saved| !saved.leads_to_same_place(&target.connection))
    }

    /// Takes over a change to the connection. An open session cannot move to
    /// another server, so it stays as it is, and so does what the tab shows.
    fn adopt_details(&mut self, cx: &mut Context<Self>) {
        let Some(target) = &self.target else {
            return;
        };
        let Some(saved) = self.saved(target.connection.id, cx) else {
            return;
        };
        let same_place = saved.leads_to_same_place(&target.connection);
        if self.link.is_some() && !same_place {
            cx.notify();
            return;
        }
        let Some(target) = &mut self.target else {
            return;
        };
        let default = target
            .connection
            .database
            .as_deref()
            .map(SharedString::from);
        // Another choice of the user stays, as long as it is the same server.
        if !same_place || self.link.is_none() && target.database == default {
            let database = saved.database.as_deref().map(SharedString::from);
            if !same_place || target.database != database {
                target.table = None;
            }
            target.database = database;
        }
        if !same_place {
            self.databases.clear();
            self.containers = None;
        }
        target.connection = saved;
        cx.notify();
    }

    /// Follows a change to the list. Stops using a connection that was deleted.
    pub(super) fn follow_connections(&mut self, cx: &mut Context<Self>) {
        let Some(target) = &self.target else {
            return;
        };
        let connections = self.connections.read(cx);
        let deleted = connections
            .list()
            .is_some_and(|list| list.iter().all(|saved| saved.id != target.connection.id));
        // A list that could not be read says nothing.
        if !deleted || connections.is_unreadable() {
            self.adopt_details(cx);
            return;
        }
        let text = "The connection was deleted.";
        self.leave_connection();
        self.notice = Some(Notice::Hint(text.into()));
        if self.run.is_some() {
            self.finish(Err(DriverError::new(ErrorKind::Cancelled, text)), cx);
        }
        self.end_export(Err(text.into()), cx);
        cx.notify();
    }

    fn choose_connection(&mut self, id: ConnectionId, window: &mut Window, cx: &mut Context<Self>) {
        let same = |target: &Target| target.connection.id == id;
        let connected = self.link.is_some() && self.target.as_ref().is_some_and(same);
        if self.is_running() || connected && self.changed(cx).is_none() {
            return;
        }
        let Some(saved) = self.saved(id, cx) else {
            return;
        };
        self.target = Some(Target {
            database: saved.database.as_deref().map(SharedString::from),
            connection: saved,
            table: None,
        });
        self.databases.clear();
        self.containers = None;
        self.notice = None;
        self.set_kind(self.document.kind, window, cx);
        // Now rather than at the first run, to offer the databases.
        self.connect(None, window, cx);
    }

    fn choose_database(
        &mut self,
        name: &SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = &mut self.target else {
            return;
        };
        let running = self.run.is_some() || self.export.is_some();
        if running || target.database.as_ref() == Some(name) {
            return;
        }
        self.notice = None;
        match &mut self.link {
            None => {
                target.database = Some(name.clone());
                target.table = None;
            }
            Some(link) if matches!(link.reach, Reach::Database { .. }) => {
                // A session that never ran anything has nothing to lose.
                let replaces = link.used.then_some(Replaced::Left);
                target.database = Some(name.clone());
                self.connect(replaces, window, cx);
            }
            // The server confirms it with an event.
            Some(link) => {
                if let Some(session) = &link.session {
                    link.switching = Some(session.use_database(name.to_string()));
                }
            }
        }
        cx.notify();
    }

    pub(super) fn connect(
        &mut self,
        replaces: Option<Replaced>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = &self.target else {
            return;
        };
        self.sent = None;
        self.containers
            .take_if(|containers| containers.is_loading());
        let mut saved = target.connection.clone();
        saved.database = target.database.as_ref().map(ToString::to_string);
        let opening = self
            .connections
            .update(cx, |connections, cx| connections.open(&saved, cx));
        let events = cx.spawn_in(window, async move |this, cx| {
            let mut events = match opening.await {
                Ok((session, connecting, events)) => {
                    let _ = this.update(cx, |this, _| {
                        if let Some(link) = &mut this.link {
                            link.session = Some(session);
                            link.connecting = Some(connecting);
                        }
                        this.send();
                    });
                    events
                }
                Err(problem) => {
                    let _ = this.update(cx, |this, cx| this.fail_to_connect(problem, None, cx));
                    return;
                }
            };
            while let Some(event) = events.recv().await {
                let received = this.update_in(cx, |this, window, cx| {
                    match this.receive_export(event, cx) {
                        Ok(delivery) => delivery,
                        Err(event) => {
                            this.receive(event, window, cx);
                            None
                        }
                    }
                });
                match received {
                    // Waits for the disk. Fails when the export has ended.
                    Ok(Some((to_file, what))) => {
                        let _ = to_file.send(what).await;
                    }
                    Ok(None) => {}
                    Err(_) => return,
                }
            }
            let _ = this.update_in(cx, |this, window, cx| this.replace_session(window, cx));
        });
        self.link = Some(Link {
            session: None,
            connecting: None,
            connected: false,
            reach: Reach::Server,
            listing: None,
            switching: None,
            replaces,
            used: false,
            _events: events,
        });
        cx.notify();
    }

    /// Sends the query that is waiting, if there is a session for it.
    fn send(&mut self) {
        let (Some(run), Some(link)) = (&mut self.run, &mut self.link) else {
            return;
        };
        if let Some(session) = &link.session
            && run.request.is_none()
        {
            // The list of databases can wait. It is asked for again later.
            link.listing
                .take_if(|listing| matches!(listing, Listing::Here(_)));
            link.used = true;
            self.containers
                .take_if(|containers| containers.is_loading());
            let table = self.target.as_ref();
            let table = table.and_then(|target| target.table.as_ref());
            run.request = Some(session.run_query(QueryRequest {
                table: table.map(ToString::to_string),
                ..QueryRequest::new(run.text.clone())
            }));
        }
    }

    fn receive(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let answers = |request: &mut RequestHandle| request.id() == event.request;
        let result = match event.kind {
            EventKind::DatabaseChanged(name) => {
                let name = SharedString::from(name);
                if let Some(target) = &mut self.target
                    && target.database.as_ref() != Some(&name)
                {
                    target.database = Some(name);
                    target.table = None;
                }
                cx.notify();
                return;
            }
            EventKind::Query(query) => {
                let run = self.run.as_mut().and_then(|run| run.request.as_mut());
                if run.is_some_and(answers) {
                    let query = self.in_editor(query);
                    self.output
                        .update(cx, |output, cx| output.receive(query, window, cx));
                }
                return;
            }
            EventKind::Finished(result) => result,
        };

        if self.receive_containers(event.request, &result, cx) {
            return;
        }
        let Some(link) = &mut self.link else {
            return;
        };
        if link.connecting.take_if(answers).is_some() {
            match result {
                Ok(answer) => {
                    link.connected = true;
                    if let Answer::Connected(reach) = answer {
                        link.reach = reach;
                    }
                    if let Some(replaced) = link.replaces {
                        self.notice = Some(Notice::Reset(replaced.replaced(self.has_state())));
                    }
                    if let Some(run) = &self.run {
                        self.sent = Some(self.sending(run.text.clone()));
                        self.output
                            .update(cx, |output, cx| output.set_phase(Phase::Running, cx));
                    }
                }
                Err(error) => {
                    self.fail_to_connect(Problem::from(&error), Some(error), cx);
                    return;
                }
            }
        } else if link.switching.take_if(answers).is_some() {
            if let Err(error) = result {
                self.notice = Some(Notice::Problem(Problem {
                    title: "Couldn’t change the database",
                    message: error.message.into(),
                }));
            }
        } else if link
            .listing
            .take_if(|listing| match listing {
                Listing::Here(request) => answers(request),
                Listing::Elsewhere { .. } => false,
            })
            .is_some()
        {
            // Without a list the current database is still shown, and the menu
            // offers to try again.
            if let Ok(Answer::Databases(names)) = result {
                self.databases = names.into_iter().map(SharedString::from).collect();
            }
            self.list_containers(cx);
            cx.notify();
            return;
        } else if let Some(run) = &mut self.run
            && run.request.as_mut().is_some_and(answers)
        {
            let lines_above = run.lines_above;
            let may_have_changed = !self.target.as_ref().is_some_and(|target| {
                self.connections
                    .read(cx)
                    .only_reads(target.connection.kind, &run.text)
            });
            let result = result.map(|_| ()).map_err(|error| DriverError {
                message: match error.kind {
                    ErrorKind::ConnectionLost if may_have_changed => format!(
                        "{} Changes this query made may or may not be saved.",
                        error.message
                    ),
                    _ => error.message,
                },
                // The driver counts from the start of what it was sent.
                line: error.line.map(|line| line + lines_above),
                ..error
            });
            self.finish(result, cx);
        }
        self.list_databases(cx);
        cx.notify();
    }

    /// Counts the lines of a message as the editor does.
    fn in_editor(&self, event: QueryEvent) -> QueryEvent {
        let lines_above = self.run.as_ref().map_or(0, |run| run.lines_above);
        match event {
            QueryEvent::Message(message) => QueryEvent::Message(ServerMessage {
                line: message.line.map(|line| line + lines_above),
                ..message
            }),
            other => other,
        }
    }

    pub(super) fn list_databases(&mut self, cx: &mut Context<Self>) {
        self.list_containers(cx);
        let is_running = self.is_running();
        if let (Some(link), Some(target)) = (&mut self.link, &self.target)
            && let Some(session) = &link.session
            && link.connected
            && link.listing.is_none()
            && self.databases.is_empty()
        {
            let list_from = match &link.reach {
                Reach::Database { list_from } => list_from.clone(),
                Reach::Server => None,
            };
            link.listing = match list_from {
                Some(database) => {
                    let listing = self.connections.update(cx, |connections, cx| {
                        connections.list_from(&target.connection, database, cx)
                    });
                    let task = cx.spawn(async move |this, cx| {
                        let result = listing.await;
                        let _ = this.update(cx, |this, cx| this.listed_elsewhere(result, cx));
                    });
                    Some(Listing::Elsewhere { _task: task })
                }
                None if is_running => None,
                None => Some(Listing::Here(session.list_databases())),
            };
        }
    }

    fn listed_elsewhere(&mut self, result: Result<Vec<String>, Problem>, cx: &mut Context<Self>) {
        if let Some(link) = &mut self.link {
            link.listing = None;
            if result.is_err() {
                // The user may not open that database. The session knows its own.
                link.reach = Reach::Database { list_from: None };
            }
        }
        match result {
            Ok(names) => {
                self.databases = names.into_iter().map(SharedString::from).collect();
            }
            Err(_) => self.list_databases(cx),
        }
        cx.notify();
    }

    fn finish(&mut self, result: Result<(), DriverError>, cx: &mut Context<Self>) {
        self.run = None;
        self.output
            .update(cx, |output, cx| output.finish(result, cx));
    }

    /// `error` is missing when the driver was never asked.
    fn fail_to_connect(
        &mut self,
        mut problem: Problem,
        error: Option<DriverError>,
        cx: &mut Context<Self>,
    ) {
        let replaces = self.link.take().and_then(|link| link.replaces);
        if self.run.is_some() {
            let error =
                error.unwrap_or_else(|| DriverError::new(ErrorKind::Connect, &*problem.message));
            self.finish(Err(error), cx);
        }
        // This takes the place of the notice about the lost session.
        if let Some(replaced) = replaces {
            problem.message =
                format!("{} {}", problem.message, replaced.gone(self.has_state())).into();
        }
        self.notice = Some(Notice::Problem(problem));
        self.adopt_details(cx);
        cx.notify();
    }

    /// Opens a new session after the last one ended. Nothing runs on it by
    /// itself: the user has to know first that the old state is gone.
    ///
    /// If the connection was changed, it does not even connect: the next session
    /// is on another server, and the user should start it.
    fn replace_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let changed = self.changed(cx).is_some();
        let has_state = self.has_state();
        let Some(link) = self.link.take() else {
            return;
        };
        if self.run.is_some() {
            self.finish(Err(DriverError::connection_lost()), cx);
        }
        self.fail_export(DriverError::connection_lost(), cx);
        if changed {
            self.adopt_details(cx);
            self.notice = Some(Notice::Reset(match has_state {
                true => {
                    "The connection was lost. Temporary tables and open transactions are gone. The \
                     next run uses the new details of the connection."
                }
                false => {
                    "The connection was lost. The next run uses the new details of the connection."
                }
            }));
            return;
        }
        // A server that ends every session must not be asked for ever.
        if link.replaces == Some(Replaced::Lost) && !link.used {
            self.notice = Some(Notice::Problem(Problem::from(
                &DriverError::connection_lost(),
            )));
            cx.notify();
            return;
        }
        self.notice = Some(Notice::Reset(match has_state {
            true => {
                "The connection was lost. Temporary tables and open transactions are gone. \
                 Connecting again."
            }
            false => "The connection was lost. Connecting again.",
        }));
        self.connect(Some(Replaced::Lost), window, cx);
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cancelling = self.run.as_ref().is_some_and(|run| run.cancelling)
            || self.export.as_ref().is_some_and(|export| export.cancelling);
        let switching = self
            .link
            .as_ref()
            .is_some_and(|link| link.switching.is_some());
        let can_run = !self.is_running() && !switching;
        h_flex()
            .gap_1()
            .flex_1()
            .min_w_0()
            .child(
                Button::new("run-query")
                    .ghost()
                    .small()
                    .icon(icons::run().text_color(match can_run {
                        true => cx.theme().primary,
                        false => cx.theme().muted_foreground,
                    }))
                    .font_semibold()
                    .label("Run")
                    .tooltip_with_action("Run the selection or everything", &RunQuery, None)
                    .disabled(!can_run)
                    .on_click(cx.listener(|this, _, window, cx| this.run(window, cx))),
            )
            .child(
                Button::new("cancel-query")
                    .ghost()
                    .small()
                    .icon(IconName::Square)
                    .label(match cancelling {
                        true => "Cancelling",
                        false => "Cancel",
                    })
                    .tooltip_with_action("Cancel the running query or export", &CancelQuery, None)
                    .disabled(!self.is_running() || cancelling)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            )
            .child(div().w_px().h_4().mx_1().bg(cx.theme().border))
            .child(self.render_connection_menu(cx))
            .when_some(self.target.as_ref(), |this, target| {
                this.child(self.render_database_menu(target, cx))
                    .when(self.needs_container(cx), |this| {
                        this.child(self.render_container_menu(target, cx))
                    })
            })
    }

    fn render_connection_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.target.as_ref();
        let name = name.map(|target| SharedString::from(&target.connection.name));
        let label = name.clone().unwrap_or_else(|| "Choose connection".into());
        let tab = cx.weak_entity();
        picker("choose-connection", "Connection", label)
            .icon(icons::server().text_color(cx.theme().muted_foreground))
            .disabled(self.is_running())
            .dropdown_menu(move |menu, _, cx| match tab.upgrade() {
                Some(tab) => connection_menu(menu, &tab, cx),
                None => menu,
            })
    }

    fn render_database_menu(&self, target: &Target, cx: &mut Context<Self>) -> impl IntoElement {
        let label = target.database.clone();
        let label = label.unwrap_or_else(|| match target.connection.kind.has_documents() {
            // Nothing runs without one there.
            true => "Choose database".into(),
            false => "Default database".into(),
        });
        let busy = |link: &Link| link.switching.is_some() || !link.connected;
        let tab = cx.weak_entity();
        picker("choose-database", "Database", label)
            .icon(icons::database().text_color(cx.theme().muted_foreground))
            .disabled(self.is_running() || self.link.as_ref().is_some_and(busy))
            .dropdown_menu(move |menu, _, cx| match tab.upgrade() {
                Some(tab) => database_menu(menu, &tab, cx),
                None => menu,
            })
    }

    /// Stays until the tab reconnects, because it says where the query runs.
    fn render_changed(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let id = self.changed(cx)?.id;
        let place = self.target.as_ref()?.connection.place();
        let title = "Old details in use";
        let mut message =
            format!("This connection was changed, but this tab still runs on {place}.");
        if self.has_state() {
            message.push_str(
                " Reconnecting ends its session, with its temporary tables and open transactions.",
            );
        }
        Some(
            div()
                .id("connection-changed")
                .role(gpui_kit::Role::Group)
                .aria_label(title)
                .test_support()
                .flex_shrink_0()
                .p_2()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Alert::warning("alert", message).title(title)),
                        )
                        .child(
                            Button::new("reconnect")
                                .outline()
                                .small()
                                .label("Reconnect")
                                .disabled(self.is_running())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.choose_connection(id, window, cx);
                                })),
                        ),
                ),
        )
    }

    fn render_notice(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        // Running the query connects as well, but not everybody wants to run it again.
        let can_reconnect = matches!(self.notice, Some(Notice::Problem(_)))
            && self.link.is_none()
            && self.target.is_some();
        let (alert, label) = match self.notice.as_ref()? {
            Notice::Hint(text) => (Alert::info("alert", text.clone()), text.clone()),
            Notice::Reset(text) => (
                Alert::warning("alert", *text).title("Session reset"),
                "Session reset".into(),
            ),
            Notice::Problem(Problem { title, message }) => (
                Alert::error("alert", message.clone()).title(*title),
                (*title).into(),
            ),
        };
        Some(
            div()
                .id("query-notice")
                .role(gpui_kit::Role::Group)
                .aria_label(label)
                .test_support()
                .flex_shrink_0()
                .p_2()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(alert.on_close(cx.listener(
                            |this, _, _, cx| {
                                this.notice = None;
                                cx.notify();
                            },
                        ))))
                        .when(can_reconnect, |this| {
                            this.child(
                                Button::new("connect-again")
                                    .outline()
                                    .small()
                                    .label("Connect Again")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if this.link.is_none() {
                                            this.notice = None;
                                            this.connect(None, window, cx);
                                        }
                                    })),
                            )
                        }),
                ),
        )
    }
}

/// A button that shows a choice and opens a menu to change it.
pub(super) fn picker(id: &'static str, what: &str, label: SharedString) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .min_w_0()
        .max_w_64()
        .accessibility_label(format!("{what}: {label}"))
        .child(div().min_w_0().truncate().child(label))
        .dropdown_caret(true)
}

fn connection_menu(menu: PopupMenu, tab: &Entity<QueryTab>, cx: &App) -> PopupMenu {
    let this = tab.read(cx);
    let current = this.target.as_ref().map(|target| target.connection.id);
    let saved = this.connections.read(cx).list().unwrap_or_default();
    let menu = saved.iter().fold(scrolling(menu), |menu, connection| {
        let id = connection.id;
        menu.item(choice(
            tab.downgrade(),
            connection.name.clone().into(),
            current == Some(id),
            move |tab, window, cx| tab.choose_connection(id, window, cx),
        ))
    });
    menu.when(saved.is_empty(), |menu| {
        menu.menu("Add Connection…", Box::new(AddConnection))
    })
}

fn database_menu(menu: PopupMenu, tab: &Entity<QueryTab>, cx: &App) -> PopupMenu {
    let this = tab.read(cx);
    let current = this
        .target
        .as_ref()
        .and_then(|target| target.database.as_ref());
    if this.databases.is_empty() {
        let label = match &this.link {
            None => "Connect to list databases",
            Some(link) if link.listing.is_some() => {
                return menu.item(PopupMenuItem::new("Loading databases").disabled(true));
            }
            Some(_) => "Load databases again",
        };
        return menu.item(choice(
            tab.downgrade(),
            label.into(),
            false,
            |tab, window, cx| match tab.link {
                None => tab.connect(None, window, cx),
                Some(_) => tab.list_databases(cx),
            },
        ));
    }
    let ends_session = this.link.as_ref().is_some_and(|link| {
        link.connected && link.used && matches!(link.reach, Reach::Database { .. })
    });
    let menu = scrolling(menu).when(ends_session, |menu| {
        let text = "Another database ends this session, with its temporary tables";
        menu.item(PopupMenuItem::new(text).disabled(true))
            .separator()
    });
    this.databases.iter().fold(menu, |menu, database| {
        let name = database.clone();
        menu.item(choice(
            tab.downgrade(),
            name.clone(),
            current == Some(database),
            move |tab, window, cx| tab.choose_database(&name, window, cx),
        ))
    })
}

pub(super) fn scrolling(menu: PopupMenu) -> PopupMenu {
    menu.scrollable(true).max_h(px(400.)).max_w(px(400.))
}

pub(super) fn choice(
    tab: WeakEntity<QueryTab>,
    label: SharedString,
    current: bool,
    choose: impl Fn(&mut QueryTab, &mut Window, &mut Context<QueryTab>) + 'static,
) -> PopupMenuItem {
    PopupMenuItem::new(label)
        .checked(current)
        .on_click(move |_, window, cx| {
            // Fails only when the tab was closed.
            let _ = tab.update(cx, |tab, cx| choose(tab, window, cx));
        })
}

impl Render for QueryTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(view) = &self.document.view {
            return view.clone().into_any_element();
        }
        let tab = cx.weak_entity();
        let editor = Editor::new(&self.editor)
            .aria_label(self.title())
            .bordered(false)
            .p_0()
            .h(relative(1.))
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(cx.theme().mono_font_size)
            .context_menu(move |menu, _, cx| Self::editor_menu(&tab, menu, cx));
        let editor = div()
            .size_full()
            .capture_action(
                cx.listener(|this, _: &Paste, window, cx| this.before_paste(window, cx)),
            )
            .capture_any_mouse_down(cx.listener(|this, event, _, cx| {
                this.columns.press(event, this.editor.read(cx));
            }))
            .capture_any_mouse_up(cx.listener(|this, event, _, cx| {
                this.columns.release(event, &this.editor, cx);
            }))
            .child(editor);
        let is_query = self.document.kind.is_query();
        let toolbar = h_flex()
            .h(rems(2.625))
            .px_2()
            .gap_1()
            .flex_shrink_0()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(match is_query {
                true => self.render_toolbar(cx).into_any_element(),
                false => div().flex_1().into_any_element(),
            })
            .child(self.render_kind(cx));
        let content = match is_query {
            true => v_resizable("query-panels")
                .child(
                    resizable_panel()
                        .size_range(px(80.)..px(4000.))
                        .child(editor),
                )
                .child(
                    resizable_panel()
                        .size(px(320.))
                        .visible(!self.hides_results)
                        .size_range(px(80.)..px(4000.))
                        .child(self.output.clone()),
                )
                .into_any_element(),
            false => editor.into_any_element(),
        };
        v_flex()
            .size_full()
            .child(toolbar)
            .children(self.render_changed(cx).filter(|_| is_query))
            .children(self.render_notice(cx))
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}
