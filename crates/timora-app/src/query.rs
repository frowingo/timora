//! Open queries, in tabs.

mod closing;
mod columns;
mod completion;
mod confirm;
mod container;
mod document;
mod export;
mod export_all;
mod file_view;
mod folding;
mod highlight;
mod json;
mod json_view;
mod kept;
mod kind;
mod output;
mod result;
mod row_range;
mod sorting;
mod start;
mod status;
mod tab;
mod table_tab;
mod text_file;

use std::{collections::HashSet, fs, path::PathBuf};

use gpui_kit::{
    App, AppContext as _, AsyncWindowContext, Context, DispatchPhase, Entity, EventEmitter,
    ExternalPaths, FocusHandle, InputEvent as _, InteractiveElement as _, IntoElement,
    MouseMoveEvent, ParentElement as _, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _,
    WeakEntity, Window, actions,
    assets::IconName,
    canvas,
    component::{
        ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
        alert::Alert,
        button::{Button, ButtonVariants as _},
        h_flex,
        spinner::Spinner,
        tab::{Tab, TabBar},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    rems,
};

use crate::{
    connections::{Connections, SavedConnection},
    explorer::{Browse, Explorer, Show},
    history::PastQuery,
    icons,
};

use timora_core::DatabaseKind;

use document::{Opened, ReadFile};
use export::Unfinished;
use kept::{Keeper, Tabs};
use status::RunStatus;
use tab::{Origin, QueryTab, TabEvent, Target};
use table_tab::{Aspect, Shown, TableTab};

pub use kept::{Restored, TabFolder};

actions!(
    query,
    [
        NewQuery,
        CloseQuery,
        RunQuery,
        CancelQuery,
        OpenFile,
        SaveQuery,
        SaveQueryAs,
        Beautify,
        CopyResult,
        CopyWithNames,
        CopyAsJson,
        OpenCellJson
    ]
);

/// Files can be dropped anywhere on the element with this group.
pub const DROP_GROUP: &str = "drop-files";

/// Lets files be dropped after typing. GPUI takes no element for hovered until
/// the mouse moves again, and a drag from another program does not count.
pub fn see_drags() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, (), window, _| {
            window.on_mouse_event(|event: &MouseMoveEvent, phase, window, cx| {
                let unseen = cx.has_active_drag() && window.last_input_was_keyboard();
                if unseen && phase == DispatchPhase::Capture {
                    let event = event.clone();
                    window.defer(cx, move |window, cx| {
                        window.dispatch_event(event.to_platform_input(), cx);
                    });
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// Ending the app does not wait for exports.
pub fn init(cx: &mut App) {
    table_tab::init(cx);
    cx.on_app_quit(|cx| {
        cx.default_global::<Unfinished>().remove();
        async {}
    })
    .detach();
}

/// Open queries: a tab bar and the active one.
///
/// `active` is a valid index unless there is no tab. Then a start screen is shown.
pub struct QueryPane {
    connections: Entity<Connections>,
    /// Knows the names of tables and columns.
    explorer: WeakEntity<Explorer>,
    tabs: Vec<OpenTab>,
    active: usize,
    /// How many tabs there have been, for the number that identifies the next.
    opened: usize,
    keeper: Entity<Keeper>,
    /// Something about the kept tabs the user has to know.
    notice: Option<SharedString>,
    /// Reads the files that the user chose.
    opening: Option<Task<()>>,
    /// Reads the files that were dropped on the window.
    dropped: Option<Task<()>>,
    /// Formats the JSON of a cell.
    formatting: Option<Task<()>>,
    _keeper: Subscription,
    status: Entity<RunStatus>,
    start_focus: FocusHandle,
    /// Where the first tab after the start screen runs, as the last one did.
    last_origin: Origin,
}

/// The connection and the database of a tab.
pub struct Place {
    pub connection: SharedString,
    pub database: Option<SharedString>,
    pub connected: bool,
}

/// What the other parts of the window need to know.
pub enum PaneEvent {
    /// A query starts.
    Ran(PastQuery),
    /// The user dropped folders, which have no tab.
    Folders(Vec<PathBuf>),
}

impl EventEmitter<PaneEvent> for QueryPane {}

struct OpenTab {
    view: TabView,
    /// The tab bar shows which queries run.
    _changes: Vec<Subscription>,
}

#[derive(Clone)]
enum TabView {
    Query(Entity<QueryTab>),
    Table(Entity<TableTab>),
}

impl TabView {
    fn query(&self) -> Option<&Entity<QueryTab>> {
        match self {
            Self::Query(tab) => Some(tab),
            Self::Table(_) => None,
        }
    }

    fn number(&self, cx: &App) -> usize {
        match self {
            Self::Query(tab) => tab.read(cx).number(),
            Self::Table(tab) => tab.read(cx).number(),
        }
    }

    fn title(&self, cx: &App) -> SharedString {
        match self {
            Self::Query(tab) => tab.read(cx).title(),
            Self::Table(tab) => tab.read(cx).title(),
        }
    }

    fn origin(&self, cx: &App) -> Origin {
        match self {
            Self::Query(tab) => tab.read(cx).origin(),
            Self::Table(tab) => tab.read(cx).origin(),
        }
    }

    fn is_running(&self, cx: &App) -> bool {
        match self {
            Self::Query(tab) => tab.read(cx).is_running(),
            Self::Table(tab) => tab.read(cx).is_running(),
        }
    }

    /// Whether the tab bar marks it as not saved.
    fn is_changed(&self, cx: &App) -> bool {
        match self {
            Self::Query(tab) => tab.read(cx).document.is_changed(),
            Self::Table(tab) => tab.read(cx).has_unsaved_rows(cx),
        }
    }

    /// Whether closing it would lose something.
    fn has_unsaved_work(&self, cx: &App) -> bool {
        match self {
            Self::Query(tab) => tab.read(cx).has_unsaved_text(cx),
            Self::Table(tab) => tab.read(cx).has_unsaved_rows(cx),
        }
    }

    fn cancel(&self, cx: &mut App) {
        match self {
            Self::Query(tab) => tab.update(cx, |tab, cx| tab.cancel(cx)),
            Self::Table(tab) => tab.update(cx, |tab, cx| tab.cancel(cx)),
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Query(tab) => tab.update(cx, |tab, cx| tab.focus(window, cx)),
            Self::Table(tab) => tab.update(cx, |tab, cx| tab.focus(window, cx)),
        }
    }
}

/// What is at a path that the user chose.
enum Found {
    /// The tab with this number shows it already.
    Shown(usize),
    Folder,
    File(Opened),
}

impl QueryPane {
    /// Shows the tabs that were open last time.
    pub fn new(
        connections: Entity<Connections>,
        explorer: &Entity<Explorer>,
        (folder, restored): (TabFolder, Restored),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let keeper = cx.new(|cx| Keeper::new(folder, cx));
        let mut pane = Self {
            connections,
            explorer: explorer.downgrade(),
            tabs: Vec::new(),
            active: 0,
            opened: 0,
            _keeper: cx.observe(&keeper, |_, _, cx| cx.notify()),
            keeper,
            notice: restored.notice.map(SharedString::from),
            opening: None,
            dropped: None,
            formatting: None,
            status: cx.new(|_| RunStatus::default()),
            start_focus: cx.focus_handle(),
            last_origin: Origin::default(),
        };
        let Tabs { tabs, active } = restored.tabs;
        for tab in tabs {
            let number = pane.next_number();
            let connections = pane.connections.clone();
            let view = cx.new(|cx| QueryTab::restore(tab, number, connections, window, cx));
            pane.add(view, window, cx);
        }
        pane.activate(active, window, cx);
        pane
    }

    fn next_number(&mut self) -> usize {
        self.opened += 1;
        self.opened
    }

    fn add(&mut self, view: Entity<QueryTab>, window: &mut Window, cx: &mut Context<Self>) {
        completion::offer_names(&view, self.explorer.clone(), cx);
        self.tabs.push(OpenTab {
            _changes: vec![
                cx.observe(&view, |this, _, cx| {
                    this.name_tabs(cx);
                    this.keep(cx);
                    this.follow_run(cx);
                    cx.notify();
                }),
                cx.subscribe_in(&view, window, |this, _, event, window, cx| match event {
                    TabEvent::Ran(query) => cx.emit(PaneEvent::Ran(query.clone())),
                    TabEvent::ShowJson(json) => this.show_json(json.clone(), window, cx),
                }),
            ],
            view: TabView::Query(view),
        });
        self.name_tabs(cx);
    }

    fn queries(&self) -> impl Iterator<Item = &Entity<QueryTab>> {
        self.tabs.iter().filter_map(|tab| tab.view.query())
    }

    /// The position of the first query that is so.
    fn find_query(&self, is: impl Fn(&Entity<QueryTab>) -> bool) -> Option<usize> {
        let mut tabs = self.tabs.iter();
        tabs.position(|tab| tab.view.query().is_some_and(&is))
    }

    /// Gives every tab without a file the lowest number that is free for its
    /// kind. A tab keeps its name while it has the same kind.
    fn name_tabs(&self, cx: &mut Context<Self>) {
        let mut taken = HashSet::new();
        let mut unnamed = Vec::new();
        for view in self.queries() {
            let tab = view.read(cx);
            let word = (!tab.has_file()).then(|| tab.document.kind.untitled());
            match (tab.named, word) {
                (None, None) => {}
                // Two windows whose tabs came together can have used the same.
                (Some(named), Some(word)) if named.0 == word && taken.insert(named) => {}
                (_, word) => unnamed.push((view, word)),
            }
        }
        for (view, word) in unnamed {
            let named = word.and_then(|word| {
                let mut names = (1..).map(|number| (word, number));
                names.find(|name| taken.insert(*name))
            });
            view.update(cx, |tab, cx| {
                tab.named = named;
                cx.notify();
            });
        }
    }

    /// Hands over the tabs as they are now, to be written soon.
    fn keep(&self, cx: &mut Context<Self>) {
        let tabs: Vec<_> = self.queries().map(|tab| tab.read(cx).kept(cx)).collect();
        let before = self.tabs.iter().take(self.active);
        let before = before.filter(|tab| tab.view.query().is_some()).count();
        let tabs = Tabs {
            // The tab of a table is not kept.
            active: before.min(tabs.len().saturating_sub(1)),
            tabs,
        };
        self.keeper.update(cx, |keeper, cx| keeper.keep(tabs, cx));
    }

    /// Writes the open tabs now, or returns `None` if they are on disk already.
    pub fn save_tabs(&self, cx: &mut Context<Self>) -> Option<Task<Result<(), SharedString>>> {
        self.keep(cx);
        self.keeper.update(cx, |keeper, cx| {
            (!keeper.is_saved()).then(|| keeper.save_now(cx))
        })
    }

    /// Stops everything that runs, when the window closes.
    pub fn cancel_all(&self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.view.cancel(cx);
        }
    }

    /// Whether quitting without the kept tabs would lose text.
    pub fn has_unsaved_text(&self, cx: &App) -> bool {
        let mut tabs = self.queries();
        tabs.any(|tab| tab.read(cx).has_unsaved_text(cx))
    }

    /// Goes to a table with changes that are not in the database, if there is one.
    /// They are not kept for the next start.
    pub fn show_unsaved_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut tabs = self.tabs.iter();
        let index = tabs.position(|tab| match &tab.view {
            TabView::Table(tab) => tab.read(cx).has_unsaved_rows(cx),
            TabView::Query(_) => false,
        });
        if let Some(index) = index {
            self.activate(index, window, cx);
        }
        index.is_some()
    }

    fn position(&self, number: usize, cx: &App) -> Option<usize> {
        let mut tabs = self.tabs.iter();
        tabs.position(|tab| tab.view.number(cx) == number)
    }

    /// Opens an empty query in a new tab and focuses it. It uses the connection
    /// of the active one.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (number, connections) = (self.next_number(), self.connections.clone());
        let from = match self.active_tab() {
            Some(tab) => tab.origin(cx),
            None => self.last_origin.clone(),
        };
        let view = cx.new(|cx| QueryTab::new(number, from, connections, window, cx));
        self.add(view, window, cx);
        self.activate(self.tabs.len() - 1, window, cx);
    }

    /// Opens a tab, unless the active one is still empty.
    fn open_empty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_untouched = |tab: &Entity<QueryTab>| tab.read(cx).is_untouched(cx);
        if !self.active().is_some_and(is_untouched) {
            self.open(window, cx);
        }
    }

    /// Goes to the tab without a file that has exactly this text, if there is one.
    fn go_to(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let index = self.find_query(|tab| {
            let tab = tab.read(cx);
            let shown = tab.editor.read(cx).text();
            !tab.has_file() && shown.len() == text.len() && *shown == text
        });
        if let Some(index) = index {
            self.activate(index, window, cx);
        }
        index.is_some()
    }

    /// Opens a query that ran before, without running it.
    pub fn reopen(&mut self, query: &PastQuery, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.find_query(|tab| tab.read(cx).shows(query, cx)) {
            self.activate(index, window, cx);
            return;
        }
        self.open_empty(window, cx);
        self.update_active(cx, |tab, cx| tab.show_query(query.clone(), window, cx));
        self.focus(window, cx);
    }

    /// Opens the JSON of a cell in a tab.
    fn show_json(&mut self, json: String, window: &mut Window, cx: &mut Context<Self>) {
        let format = cx.background_spawn(async move {
            match json::beautify(&json, "") {
                Ok(formatted) => (formatted, None),
                Err(invalid) => (json, Some(invalid)),
            }
        });
        self.formatting = Some(cx.spawn_in(window, async move |this, cx| {
            let (text, invalid) = format.await;
            // Fails only when the window is closing.
            let _ = this.update_in(cx, |this, window, cx| {
                if this.go_to(&text, window, cx) {
                    return;
                }
                this.open(window, cx);
                this.update_active(cx, |tab, cx| tab.show_json(text, invalid, window, cx));
            });
        }));
    }

    /// Opens a tab that shows what is in a table.
    pub fn browse(&mut self, browse: &Browse, window: &mut Window, cx: &mut Context<Self>) {
        let aspect = match &browse.show {
            Show::Rows(query) => return self.browse_rows(browse, query.clone(), window, cx),
            Show::Design => Aspect::Design,
            Show::Editor => Aspect::Rows,
        };
        let shown = Shown {
            connection: browse.connection.clone(),
            database: browse.database.clone(),
            table: browse.table.clone(),
            name: browse.name.clone(),
            aspect,
        };
        let mut tabs = self.tabs.iter();
        let open = tabs.position(|tab| match &tab.view {
            TabView::Table(tab) => tab.read(cx).shows(&shown),
            TabView::Query(_) => false,
        });
        if let Some(index) = open {
            self.activate(index, window, cx);
            return;
        }
        let (number, connections) = (self.next_number(), self.connections.clone());
        let view = cx.new(|cx| TableTab::new(number, shown, connections, window, cx));
        self.tabs.push(OpenTab {
            _changes: vec![cx.observe(&view, |_, _, cx| cx.notify())],
            view: TabView::Table(view),
        });
        self.activate(self.tabs.len() - 1, window, cx);
    }

    fn browse_rows(
        &mut self,
        browse: &Browse,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_empty(window, cx);
        let Some(tab) = self.active().cloned() else {
            return;
        };
        let can = self
            .connections
            .read(cx)
            .capabilities(browse.connection.kind);
        let target = Target {
            connection: browse.connection.clone(),
            database: Some(browse.database.clone().into()),
            table: can
                .is_some_and(|can| can.queries_one_table)
                .then(|| SharedString::from(&browse.table.name)),
        };
        tab.update(cx, |tab, cx| {
            tab.start(target, query, window, cx);
            tab.focus(window, cx);
        });
    }

    /// Lets the user choose files and opens each in a tab.
    pub fn open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let paths = match chosen.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Err(error)) => {
                    let _ = this.update_in(cx, |_, window, cx| {
                        say(
                            window,
                            cx,
                            "Couldn’t show the open dialog",
                            format!("{error}."),
                        );
                    });
                    return;
                }
                _ => return,
            };
            Self::show_paths(&this, paths, cx).await;
        }));
    }

    /// Opens files that were dropped on the window, each in a tab.
    pub fn open_dropped(
        &mut self,
        files: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The answer to a question comes first.
        if window.has_active_dialog(cx) {
            return;
        }
        self.open_paths(files.paths().to_vec(), window, cx);
    }

    /// Opens files, each in a tab.
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.dropped.take();
        self.dropped = Some(cx.spawn_in(window, async move |this, cx| {
            // More can come while the first are being read.
            if let Some(before) = before {
                before.await;
            }
            Self::show_paths(&this, paths, cx).await;
        }));
    }

    async fn show_paths(this: &WeakEntity<Self>, paths: Vec<PathBuf>, cx: &mut AsyncWindowContext) {
        let (mut failed, mut folders) = (Vec::new(), Vec::new());
        for path in paths {
            let Ok(open) = this.read_with(cx, |this, cx| this.shown_paths(cx)) else {
                return;
            };
            let read = cx.background_spawn({
                let path = path.clone();
                async move {
                    let same = |other: &PathBuf| match fs::canonicalize(&path) {
                        Ok(real) => fs::canonicalize(other).is_ok_and(|other| other == real),
                        Err(_) => false,
                    };
                    match open.into_iter().find(|(_, other)| same(other)) {
                        Some((number, _)) => Ok(Found::Shown(number)),
                        None if path.is_dir() => Ok(Found::Folder),
                        None => ReadFile::read(path).map(Found::File),
                    }
                }
            });
            let read = read.await;
            let shown = this.update_in(cx, |this, window, cx| match read {
                Ok(Found::Folder) => folders.push(path),
                Ok(Found::File(file)) => this.show_file(file, window, cx),
                Ok(Found::Shown(number)) => {
                    if let Some(index) = this.position(number, cx) {
                        this.activate(index, window, cx);
                    }
                }
                Err(error) => {
                    let name = path.file_name().unwrap_or(path.as_os_str());
                    failed.push((name.to_string_lossy().into_owned(), error));
                }
            });
            if shown.is_err() {
                return;
            }
        }
        if !folders.is_empty() {
            let _ = this.update(cx, |_, cx| cx.emit(PaneEvent::Folders(folders)));
        }
        let (title, text) = match failed.as_slice() {
            [] => return,
            [(name, error)] => (format!("Couldn’t open “{name}”"), error.clone()),
            several => {
                let lines = several
                    .iter()
                    .map(|(name, error)| format!("“{name}”: {error}"));
                let lines: Vec<_> = lines.collect();
                let title = format!("Couldn’t open {} files", several.len());
                (title, lines.join(" "))
            }
        };
        let _ = this.update_in(cx, |_, window, cx| say(window, cx, title, text));
    }

    fn shown_paths(&self, cx: &App) -> Vec<(usize, PathBuf)> {
        let tabs = self.queries().map(|tab| tab.read(cx));
        tabs.filter_map(|tab| Some((tab.number(), tab.document.path()?.to_owned())))
            .collect()
    }

    fn show_file(&mut self, file: Opened, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.active().map(|tab| tab.read(cx));
        let replaced = before.filter(|tab| tab.is_untouched(cx));
        let replaced = replaced.map(QueryTab::number);
        self.open(window, cx);
        self.update_active(cx, |tab, cx| match file {
            Opened::Text(file) => tab.show_file(file, window, cx),
            Opened::Other(path, stamp) => tab.show_only(path, stamp, window, cx),
        });
        if let Some(number) = replaced {
            self.close(number, window, cx);
        }
    }

    pub fn save_active(&mut self, elsewhere: bool, window: &mut Window, cx: &mut Context<Self>) {
        // It could be the question whether to save.
        if window.has_active_dialog(cx) {
            return;
        }
        if let Some(TabView::Table(tab)) = self.active_tab() {
            tab.update(cx, |tab, cx| tab.save(window, cx).detach());
        }
        self.update_active(cx, |tab, cx| tab.save(elsewhere, window, cx).detach());
    }

    pub fn beautify_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_active(cx, |tab, cx| tab.beautify(window, cx));
    }

    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            let number = tab.number(cx);
            self.ask_to_close(number, window, cx);
        }
    }

    pub fn run_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(TabView::Table(tab)) = self.active_tab() {
            tab.update(cx, |tab, cx| tab.reload(window, cx));
        }
        self.update_active(cx, |tab, cx| tab.run(window, cx));
    }

    pub fn cancel_active(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab().cloned() {
            tab.cancel(cx);
        }
    }

    /// `None` if the active tab has no place for results.
    pub fn shows_results(&self, cx: &App) -> Option<bool> {
        self.active()?.read(cx).shows_results()
    }

    pub fn toggle_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_active(cx, |tab, cx| tab.toggle_results(window, cx));
    }

    /// Where the active tab runs.
    pub fn active_place(&self, cx: &App) -> Option<Place> {
        match self.active_tab()? {
            TabView::Query(tab) => tab.read(cx).place(),
            TabView::Table(tab) => Some(tab.read(cx).place()),
        }
    }

    /// How the last run of the active tab went.
    pub fn status(&self) -> &Entity<RunStatus> {
        &self.status
    }

    /// Shows the run of the active tab in the status bar.
    fn follow_run(&self, cx: &mut Context<Self>) {
        let output = self.active().and_then(|tab| tab.read(cx).query_output());
        self.status
            .update(cx, |status, cx| status.follow(output, cx));
    }

    fn update_active(
        &self,
        cx: &mut Context<Self>,
        action: impl FnOnce(&mut QueryTab, &mut Context<QueryTab>),
    ) {
        if let Some(tab) = self.active() {
            tab.update(cx, action);
            // The observer of a tab that was opened just now misses its first changes.
            self.name_tabs(cx);
            self.keep(cx);
        }
    }

    /// The connections the queries have open sessions on, with the details that
    /// each session uses.
    pub fn connected<'a>(
        &'a self,
        cx: &'a gpui_kit::App,
    ) -> impl Iterator<Item = &'a SavedConnection> {
        self.tabs.iter().filter_map(|tab| match &tab.view {
            TabView::Query(tab) => tab.read(cx).connected(),
            TabView::Table(tab) => tab.read(cx).connected(),
        })
    }

    /// Gives the focus to the text of the active tab, or to the start screen.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_tab() {
            Some(tab) => tab.focus(window, cx),
            None => self.start_focus.focus(window, cx),
        }
    }

    /// The active tab, if it is one with text.
    fn active(&self) -> Option<&Entity<QueryTab>> {
        self.active_tab()?.query()
    }

    fn active_tab(&self) -> Option<&TabView> {
        self.tabs.get(self.active).map(|tab| &tab.view)
    }

    /// Closes a tab, which also cancels its query and closes its session.
    fn close(&mut self, number: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.position(number, cx) else {
            return;
        };
        self.last_origin = self.tabs.remove(index).view.origin(cx);
        let active = active_after_close(self.active, index, self.tabs.len());
        self.activate(active, window, cx);
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index.min(self.tabs.len().saturating_sub(1));
        self.focus(window, cx);
        self.keep(cx);
        self.follow_run(cx);
        cx.notify();
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .map(|tab| {
                let tab = &tab.view;
                let is_table = tab.query().is_none();
                let about = (tab.number(cx), tab.title(cx), is_table);
                (about, tab.is_changed(cx), tab.is_running(cx))
            })
            .collect();
        let active = self.active_tab().map(|tab| tab.number(cx));
        TabBar::new("query-tabs")
            .h(rems(2.375))
            .flex_shrink_0()
            .selected_index(self.active)
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                this.activate(*index, window, cx);
            }))
            .children(
                tabs.into_iter()
                    .map(|((number, title, is_table), changed, running)| {
                        let close = format!("Close {title}");
                        let active = active == Some(number);
                        Tab::new()
                            .min_h(rems(2.375))
                            .label(title.clone())
                            .when(changed, |tab| tab.aria_label(format!("{title}, unsaved")))
                            .when(active, |tab| tab.font_semibold())
                            .prefix(
                                h_flex().pl_3().child(match running {
                                    true => Spinner::new().xsmall().into_any_element(),
                                    false => match is_table {
                                        true => icons::table(DatabaseKind::SqlServer),
                                        false => Icon::new(IconName::FileText),
                                    }
                                    .small()
                                    .when(active, |icon| icon.text_color(cx.theme().primary))
                                    .into_any_element(),
                                }),
                            )
                            .suffix(
                                h_flex()
                                    .pr_2()
                                    .gap_2()
                                    .when(changed, |suffix| {
                                        let dot =
                                            div().size_1p5().rounded_full().bg(cx.theme().primary);
                                        suffix.child(dot)
                                    })
                                    .child(
                                        Button::new(("close-query", number))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Close)
                                            .accessibility_label(close)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.ask_to_close(number, window, cx);
                                            })),
                                    ),
                            )
                    }),
            )
            // Without one the bar leaves out the space after the tabs.
            .suffix(div())
            .last_empty_space(
                h_flex().h_full().px_2().child(
                    Button::new("new-query")
                        .ghost()
                        .small()
                        .icon(IconName::Plus)
                        .accessibility_label("New Query")
                        .tooltip_with_action("New Query", &NewQuery, None)
                        .on_click(cx.listener(|this, _, window, cx| this.open(window, cx))),
                ),
            )
    }
}

impl QueryPane {
    fn render_notices(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let problem = self.keeper.read(cx).problem().map(|why| {
            let text = format!(
                "Your open tabs will not be there at the next start. {why} Save what you need to \
                 a file."
            );
            Alert::error("tabs-problem", text).title("Couldn’t keep the open tabs")
        });
        let notice = self.notice.clone().map(|notice| {
            Alert::warning("tabs-notice", notice).on_close(cx.listener(|this, _, _, cx| {
                this.notice = None;
                cx.notify();
            }))
        });
        let text = self.keeper.read(cx).problem().or(self.notice.as_ref())?;
        Some(
            v_flex()
                .id("kept-tabs-notice")
                .role(gpui_kit::Role::Group)
                .aria_label(text.clone())
                .test_support()
                .flex_shrink_0()
                .p_2()
                .gap_2()
                .children(problem)
                .children(notice),
        )
    }
}

fn say(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
) {
    let (title, text) = (title.into(), text.into());
    window.open_alert_dialog(cx, move |alert, _, _| {
        alert.title(title.clone()).description(text.clone())
    });
}

impl Render for QueryPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.active_tab() {
            Some(TabView::Query(tab)) => tab.clone().into_any_element(),
            Some(TabView::Table(tab)) => tab.clone().into_any_element(),
            None => self.render_start(window, cx).into_any_element(),
        };
        // Shows that files can be dropped. It takes no clicks.
        let target = div()
            .absolute()
            .inset_0()
            .group_drag_over::<ExternalPaths>(DROP_GROUP, |style| style.bg(cx.theme().drop_target));
        v_flex()
            .relative()
            .size_full()
            .min_w_0()
            .children((!self.tabs.is_empty()).then(|| self.render_tabs(cx)))
            .children(self.render_notices(cx))
            .child(div().flex_1().min_h_0().child(content))
            .child(target)
    }
}

/// The tab to show after the one at `closed` was removed, leaving `remaining`.
///
/// Keeps the same tab active when possible. When the active tab itself was
/// closed, its right neighbour takes over, or the last tab if there is none.
fn active_after_close(active: usize, closed: usize, remaining: usize) -> usize {
    let shifted = if closed < active { active - 1 } else { active };
    shifted.min(remaining.saturating_sub(1))
}

#[cfg(test)]
mod tests;
