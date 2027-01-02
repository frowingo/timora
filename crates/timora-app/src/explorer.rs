//! The sidebar listing connections and what they contain.

mod catalog;

use std::collections::{HashMap, HashSet};

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, KeyBinding, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, Window,
    actions,
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
        alert::Alert,
        button::{Button, ButtonVariant, ButtonVariants as _},
        empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle},
        h_flex,
        list::ListItem,
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
        notification::Notification,
        spinner::Spinner,
        tooltip::Tooltip,
        tree::{TreeEntry, TreeEvent, TreeItem, TreeState, tree},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, relative, rems,
};

use timora_core::{DatabaseKind, Folder, FolderParent, Names, Table};

use crate::{
    connections::{AddConnection, ConnectionId, Connections, Problem, SavedConnection, open_form},
    icons,
};
pub use catalog::KnownName;
use catalog::{Catalog, Contents, Place, Searched, View};

actions!(explorer, [Refresh]);

const KEY_CONTEXT: &str = "Explorer";

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("f5", Refresh, Some(KEY_CONTEXT))]);
}

pub struct Explorer {
    connections: Entity<Connections>,
    /// Connections that are open, being opened, or failed to open.
    open: HashMap<ConnectionId, OpenConnection>,
    /// Those that the user has closed. Only the user opens them again.
    closed: HashSet<ConnectionId>,
    /// Shows `rows`, and owns the selection and the scroll position.
    tree: Entity<TreeState>,
    /// What each visible row of the tree stands for.
    rows: HashMap<SharedString, Row>,
    _subscriptions: [Subscription; 2],
}

/// The user wants to look into a table.
pub struct Browse {
    pub connection: SavedConnection,
    pub database: String,
    pub table: Table,
    /// The name to show.
    pub name: SharedString,
    pub show: Show,
}

pub enum Show {
    /// What this query returns.
    Rows(String),
    Design,
    /// Rows that can be changed.
    Editor,
}

/// A table of an open connection.
#[derive(Clone)]
pub struct FoundTable {
    /// The name to show.
    pub name: SharedString,
    pub folder: Folder,
    connection: ConnectionId,
    connection_name: SharedString,
    /// The folder that lists it.
    place: Place,
    table: Table,
}

/// Which databases the search has looked at.
#[derive(Default)]
pub struct Coverage {
    /// So many are still loading.
    pub loading: usize,
    /// So many could not be read.
    pub failed: usize,
    pub offers: Vec<Offer>,
}

/// Databases that are searched only if the user asks for it, because each needs a
/// connection of its own.
#[derive(Clone)]
pub struct Offer {
    pub connection: ConnectionId,
    pub name: SharedString,
    pub databases: usize,
}

impl FoundTable {
    /// Where it is, for example `shop, Local server`.
    pub fn place(&self) -> SharedString {
        let database = self.place.database().unwrap_or_default();
        format!("{database}, {}", self.connection_name).into()
    }
}

impl EventEmitter<Browse> for Explorer {}

struct OpenConnection {
    catalog: Entity<Catalog>,
    _changes: Subscription,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    connection: ConnectionId,
    /// The place itself, or the one that contains the object or the note.
    place: Place,
    kind: RowKind,
    /// What the row shows. The label of its tree item is what a screen reader
    /// says, which can be more.
    text: SharedString,
    /// What it shows after its name. Can be empty.
    detail: SharedString,
}

impl Row {
    /// What the row shows when it is expanded.
    fn target(&self) -> Place {
        match &self.kind {
            RowKind::Object(object) => self.place.clone().object(object.clone()),
            _ => self.place.clone(),
        }
    }

    /// The table or view of the row, with the folder that lists it.
    fn table(&self) -> Option<(Folder, &Table)> {
        match (&self.kind, &self.place) {
            (RowKind::Object(object), Place::Folder(_, folder)) if folder.has_rows() => {
                Some((*folder, object))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RowKind {
    Place,
    Object(Table),
    Loading,
    Empty,
    Failed,
}

/// Identifies a place across changes. Quoting the name keeps it apart from what
/// the rows below add.
fn place_id(connection: ConnectionId, place: &Place) -> SharedString {
    match place {
        Place::Server => format!("{connection}"),
        Place::Database(database) => format!("{connection}/{database:?}"),
        Place::Folder(parent, folder) => {
            format!("{}/{folder:?}", place_id(connection, parent))
        }
        Place::Object(parent, Table { schema, name }) => {
            format!("{}/{schema:?}/{name:?}", place_id(connection, parent))
        }
    }
    .into()
}

impl Explorer {
    pub fn new(connections: Entity<Connections>, cx: &mut Context<Self>) -> Self {
        let tree = cx.new(|cx| TreeState::new(cx));
        let subscriptions = [
            cx.observe(&connections, |this, _, cx| this.show_connections(cx)),
            cx.subscribe(&tree, |this, _, event, cx| this.toggled(event, cx)),
        ];
        let mut explorer = Self {
            connections,
            open: HashMap::new(),
            closed: HashSet::new(),
            tree,
            rows: HashMap::new(),
            _subscriptions: subscriptions,
        };
        explorer.show_connections(cx);
        explorer
    }

    /// The connections that are open, with the details each of them uses, in
    /// the order of the list.
    pub fn connected<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a SavedConnection> {
        let saved = self.connections.read(cx).list().unwrap_or_default();
        saved
            .iter()
            .filter_map(|saved| self.catalog(saved.id))
            .map(|catalog| catalog.read(cx))
            .filter(|catalog| catalog.is_connected())
            .map(Catalog::connection)
    }

    /// The details an open connection still uses, if the saved ones now lead
    /// somewhere else.
    fn outdated<'a>(&'a self, id: ConnectionId, cx: &'a App) -> Option<&'a SavedConnection> {
        let catalog = self.catalog(id)?.read(cx);
        let saved = self.connections.read(cx).list()?;
        let saved = saved.iter().find(|saved| saved.id == id)?;
        let used = catalog.connection();
        (!catalog.is_closed() && !used.leads_to_same_place(saved)).then_some(used)
    }

    fn catalog(&self, connection: ConnectionId) -> Option<&Entity<Catalog>> {
        self.open.get(&connection).map(|open| &open.catalog)
    }

    /// Which product a connection is for.
    fn kind(&self, id: ConnectionId, cx: &App) -> Option<DatabaseKind> {
        let mut saved = self.connections.read(cx).list()?.iter();
        saved
            .find(|saved| saved.id == id)
            .map(|connection| connection.kind)
    }

    /// The query that shows what is in the table of a row.
    fn query(&self, row: &Row, cx: &App) -> Option<String> {
        let (_, table) = row.table()?;
        let kind = self.kind(row.connection, cx)?;
        self.connections.read(cx).browse(kind, table)
    }

    fn browse(&self, row: &Row, show: Show, cx: &mut Context<Self>) {
        if let Some((_, table)) = row.table()
            && let Some(connection) = self.saved(row.connection, cx)
            && let Some(database) = row.place.database()
        {
            cx.emit(Browse {
                connection,
                database: database.to_owned(),
                table: table.clone(),
                name: row.text.clone(),
                show,
            });
        }
    }

    fn saved(&self, id: ConnectionId, cx: &App) -> Option<SavedConnection> {
        let connections = self.connections.read(cx).list()?;
        connections
            .iter()
            .find(|connection| connection.id == id)
            .cloned()
    }

    /// Follows a change to the list. A deleted connection is closed. One that
    /// now leads somewhere else stays open as it is until the user reconnects.
    fn show_connections(&mut self, cx: &mut Context<Self>) {
        let connections = self.connections.read(cx).list().unwrap_or_default();
        let connections: HashMap<_, _> = connections
            .iter()
            .map(|connection| (connection.id, connection.clone()))
            .collect();
        self.open.retain(|id, open| {
            let Some(saved) = connections.get(id) else {
                return false;
            };
            let same_place = open
                .catalog
                .read(cx)
                .connection()
                .leads_to_same_place(saved);
            if same_place {
                let saved = saved.clone();
                open.catalog.update(cx, |catalog, _| catalog.follow(saved));
            }
            // What a closed one listed belongs to the old place.
            same_place || !open.catalog.read(cx).is_closed()
        });
        self.update_tree(cx);
    }

    fn toggled(&mut self, event: &TreeEvent, cx: &mut Context<Self>) {
        let (id, expanded) = match event {
            TreeEvent::Expanded(id) => (id, true),
            TreeEvent::Collapsed(id) => (id, false),
        };
        let Some(row) = self.rows.get(id).cloned() else {
            return;
        };
        match (self.catalog(row.connection).cloned(), expanded) {
            (Some(_), true) if self.is_elsewhere(row.connection, cx) => {
                self.connect(row.connection, cx);
            }
            (Some(catalog), true) => {
                catalog.update(cx, |catalog, cx| catalog.expand(&row.target(), cx));
            }
            (Some(catalog), false) => {
                catalog.update(cx, |catalog, cx| catalog.collapse(&row.target(), cx));
            }
            (None, _) => self.connect(row.connection, cx),
        }
    }

    fn open_table(&mut self, row: &Row, cx: &mut Context<Self>) {
        if let Some(query) = self.query(row, cx) {
            self.browse(row, Show::Rows(query), cx);
        }
    }

    /// Opens a collection, because there is little else to do with one. On a table
    /// a query that nobody asked for could be a surprise.
    fn open_collection(&mut self, row: &Row, cx: &mut Context<Self>) {
        let kind = self.kind(row.connection, cx);
        if kind.is_some_and(DatabaseKind::has_documents) {
            self.open_table(row, cx);
        }
    }

    /// The tables that are loaded, in the order of the sidebar.
    pub fn tables(&self, cx: &App) -> Vec<FoundTable> {
        let saved = self.connections.read(cx).list().unwrap_or_default();
        let catalogs = saved.iter().filter_map(|saved| self.catalog(saved.id));
        let catalogs = catalogs.map(|catalog| catalog.read(cx));
        catalogs
            .filter(|catalog| catalog.is_connected())
            .flat_map(|catalog| {
                let connection = catalog.connection();
                let tables = catalog.tables(cx).into_iter();
                tables.filter_map(|(place, item)| {
                    let Place::Folder(_, folder) = place else {
                        return None;
                    };
                    Some(FoundTable {
                        name: item.label.clone(),
                        folder,
                        connection: connection.id,
                        connection_name: SharedString::from(&connection.name),
                        place,
                        table: item.object.clone(),
                    })
                })
            })
            .collect()
    }

    /// The names that fit at a place of a query for this connection. `None` until they are
    /// known, which the next change of this may bring. Connects if needed, so that the
    /// session of the query, which can be in a transaction, is left alone.
    pub fn names(
        &mut self,
        connection: &SavedConnection,
        database: Option<&str>,
        names: &Names,
        cx: &mut Context<Self>,
    ) -> Option<Vec<KnownName>> {
        let id = connection.id;
        if self.catalog(id).is_none() && !self.closed.contains(&id) {
            self.open_catalog(id, false, cx);
        }
        let catalog = self.catalog(id).cloned();
        let catalog =
            catalog.filter(|open| open.read(cx).connection().leads_to_same_place(connection));
        let Some(catalog) = catalog else {
            return Some(Vec::new());
        };
        catalog.update(cx, |catalog, cx| catalog.names(database, names, cx))
    }

    /// Loads the tables of the open connections for the search, and of those that queries
    /// use. What needs a connection of its own stays out.
    pub fn load_tables(&mut self, used: &[ConnectionId], cx: &mut Context<Self>) {
        for id in used {
            if self.catalog(*id).is_none() && !self.closed.contains(id) {
                self.open_catalog(*id, false, cx);
            }
        }
        for open in self.open.values() {
            open.catalog
                .update(cx, |catalog, cx| catalog.search(Searched::Reachable, cx));
        }
    }

    /// Loads the tables of all databases of a connection.
    pub fn load_all_tables(&mut self, connection: ConnectionId, cx: &mut Context<Self>) {
        if let Some(catalog) = self.catalog(connection) {
            catalog.update(cx, |catalog, cx| catalog.search(Searched::Everything, cx));
        }
    }

    /// How far the search is.
    pub fn coverage(&self, cx: &App) -> Coverage {
        let mut coverage = Coverage::default();
        let saved = self.connections.read(cx).list().unwrap_or_default();
        for saved in saved {
            let Some(catalog) = self.catalog(saved.id).map(|catalog| catalog.read(cx)) else {
                continue;
            };
            coverage.loading += catalog.databases_to_search();
            coverage.failed += catalog.databases_not_searched(cx);
            let databases = catalog.databases_to_offer(cx);
            if databases > 0 {
                coverage.offers.push(Offer {
                    connection: saved.id,
                    name: SharedString::from(&saved.name),
                    databases,
                });
            }
        }
        coverage
    }

    /// Selects a table in the sidebar, and opens it if its database can do that.
    pub fn show_table(&mut self, found: &FoundTable, cx: &mut Context<Self>) {
        let Some(catalog) = self.catalog(found.connection).cloned() else {
            return;
        };
        catalog.update(cx, |catalog, cx| {
            let path: Vec<_> = found.place.path().collect();
            for place in path.iter().rev() {
                catalog.expand(place, cx);
            }
        });
        self.update_tree(cx);
        let id = place_id(
            found.connection,
            &found.place.clone().object(found.table.clone()),
        );
        self.tree.update(cx, |tree, cx| {
            if let Some(index) = tree.index_of(&id) {
                tree.set_selected_index(Some(index), cx);
                tree.scroll_to_item(index, ScrollStrategy::Center);
            }
        });
        if let Some(row) = self.rows.get(&id).cloned() {
            self.open_collection(&row, cx);
        }
    }

    fn connect(&mut self, id: ConnectionId, cx: &mut Context<Self>) {
        self.open_catalog(id, true, cx);
    }

    fn open_catalog(&mut self, id: ConnectionId, show: bool, cx: &mut Context<Self>) {
        let Some(connection) = self.saved(id, cx) else {
            return;
        };
        self.closed.remove(&id);
        let connections = self.connections.clone();
        let catalog = cx.new(|cx| Catalog::open(connection, connections, show, cx));
        let changes = cx.observe(&catalog, |this, _, cx| this.update_tree(cx));
        self.open.insert(
            id,
            OpenConnection {
                catalog,
                _changes: changes,
            },
        );
        self.update_tree(cx);
    }

    fn disconnect(&mut self, id: ConnectionId, cx: &mut Context<Self>) {
        self.open.remove(&id);
        self.closed.insert(id);
        self.update_tree(cx);
    }

    /// Loads a place again, or connects again if the connection is closed.
    fn refresh(&mut self, row: &Row, cx: &mut Context<Self>) {
        if self.is_elsewhere(row.connection, cx) {
            self.connect(row.connection, cx);
            return;
        }
        match self.catalog(row.connection).cloned() {
            Some(catalog) => catalog.update(cx, |catalog, cx| catalog.refresh(&row.place, cx)),
            None => self.connect(row.connection, cx),
        }
    }

    /// Whether a lost connection was changed, so that connecting again must not
    /// bring back what it listed.
    fn is_elsewhere(&self, id: ConnectionId, cx: &App) -> bool {
        let Some(catalog) = self.catalog(id).map(|catalog| catalog.read(cx)) else {
            return false;
        };
        catalog.is_closed()
            && self
                .saved(id, cx)
                .is_some_and(|saved| !saved.leads_to_same_place(catalog.connection()))
    }

    fn cancel(&mut self, row: &Row, cx: &mut Context<Self>) {
        let Some(catalog) = self.catalog(row.connection).cloned() else {
            return;
        };
        if catalog.read(cx).is_connected() {
            catalog.update(cx, |catalog, cx| catalog.cancel(&row.place, cx));
        } else {
            self.disconnect(row.connection, cx);
        }
    }

    fn selected(&self, cx: &App) -> Option<&Row> {
        let item = self.tree.read(cx).selected_item()?;
        self.rows.get(&item.id)
    }

    /// Rebuilds the rows. Only what is expanded gets any, and only rows on the
    /// screen are drawn.
    fn update_tree(&mut self, cx: &mut Context<Self>) {
        let selected = self
            .tree
            .read(cx)
            .selected_item()
            .map(|item| item.id.clone());
        // If the row goes away, the nearest one above it is selected instead.
        let mut above = Vec::new();
        if let Some(row) = selected.as_ref().and_then(|id| self.rows.get(id)) {
            let path = row.place.path();
            above.extend(path.map(|place| place_id(row.connection, &place)));
        }

        self.rows.clear();
        let connections: Vec<_> = self
            .connections
            .read(cx)
            .list()
            .unwrap_or_default()
            .iter()
            .map(|connection| {
                let name = match self.outdated(connection.id, cx) {
                    Some(_) => format!("{} (old details)", connection.name).into(),
                    None => SharedString::from(&connection.name),
                };
                (connection.id, name)
            })
            .collect();
        let items: Vec<_> = connections
            .into_iter()
            .map(|(id, name)| self.place_item(id, Place::Server, name, None, cx))
            .collect();

        self.tree.update(cx, |tree, cx| {
            tree.set_items(items, cx);
            let index = selected
                .iter()
                .chain(&above)
                .find_map(|id| tree.index_of(id));
            tree.set_selected_index(index, cx);
        });
        cx.notify();
    }

    /// The label is for a screen reader, if it says more than the text.
    fn place_item(
        &mut self,
        connection: ConnectionId,
        place: Place,
        text: SharedString,
        label: Option<SharedString>,
        cx: &App,
    ) -> TreeItem {
        let catalog = self.catalog(connection).cloned();
        let catalog = catalog.as_ref().map(|catalog| catalog.read(cx));
        let id = place_id(connection, &place);
        let row = |kind, text| Row {
            connection,
            place: place.clone(),
            kind,
            text,
            detail: SharedString::default(),
        };

        let connected = catalog.is_some_and(Catalog::is_connected);
        let has_documents =
            catalog.is_some_and(|catalog| catalog.connection().kind.has_documents());
        let unit = match has_documents {
            true => "documents",
            false => "rows",
        };
        let nothing = match place {
            Place::Folder(_, Folder::Tables) => "No tables",
            Place::Folder(_, Folder::Collections) => "No collections",
            Place::Folder(_, Folder::Containers) => "No containers",
            _ => "Nothing here",
        };
        let label = match label {
            Some(label) => label,
            None if connected && place == Place::Server => format!("{text}, connected").into(),
            None => text.clone(),
        };
        // The row of an object is there already, with what its list says about it.
        if !matches!(place, Place::Object(..)) {
            self.rows.insert(id.clone(), row(RowKind::Place, text));
        }
        let item = TreeItem::new(id.clone(), label).folder(true);
        let Some(catalog) = catalog.filter(|catalog| catalog.is_expanded(&place)) else {
            return item;
        };
        let item = item.expanded(true);

        let mut note = |kind, text: &'static str| {
            let id = SharedString::from(format!("{id}#{kind:?}"));
            self.rows.insert(id.clone(), row(kind, text.into()));
            TreeItem::new(id, text)
        };
        match catalog.view(&place) {
            View::Loading if connected && !catalog.is_connecting(&place) => {
                item.child(note(RowKind::Loading, "Loading").disabled(true))
            }
            View::Loading => item.child(note(RowKind::Loading, "Connecting").disabled(true)),
            View::Failed(problem) => item.child(note(RowKind::Failed, problem.title)),
            View::Contents(Contents::Objects(items)) if items.is_empty() => {
                item.child(note(RowKind::Empty, nothing).disabled(true))
            }
            View::Contents(Contents::Databases(names)) if names.is_empty() => {
                item.child(note(RowKind::Empty, "No databases").disabled(true))
            }
            View::Contents(Contents::Databases(names)) => item.children(names.iter().map(|name| {
                let place = Place::Database(name.clone());
                self.place_item(connection, place, name.into(), None, cx)
            })),
            View::Contents(Contents::Folders(folders)) => {
                item.children(folders.iter().map(|folder| {
                    let place = place.clone().folder(*folder);
                    self.place_item(connection, place, folder.label().into(), None, cx)
                }))
            }
            View::Contents(Contents::Objects(items)) => {
                let has_folders = matches!(place, Place::Folder(_, folder) if {
                    let parent = FolderParent::ObjectIn(folder);
                    let kind = catalog.connection().kind;
                    !self.connections.read(cx).folders(kind, parent).is_empty()
                });
                item.children(items.iter().map(|listed| {
                    let name = listed.label.clone();
                    let place = place.clone().object(listed.object.clone());
                    let id = place_id(connection, &place);
                    let (detail, label): (SharedString, SharedString) = match listed.rows {
                        Some(rows) => {
                            let label = format!("{name}, {rows} {unit}");
                            (rows.to_string().into(), label.into())
                        }
                        None if listed.detail.is_empty() => (listed.detail.clone(), name.clone()),
                        None => {
                            let label = format!("{name}, {}", listed.detail);
                            (listed.detail.clone(), label.into())
                        }
                    };
                    let kind = RowKind::Object(listed.object.clone());
                    let row = Row {
                        detail,
                        ..row(kind, name.clone())
                    };
                    self.rows.insert(id.clone(), row);
                    match has_folders {
                        true => self.place_item(connection, place, name, Some(label), cx),
                        false => TreeItem::new(id, label),
                    }
                }))
            }
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .h_10()
            .pl_3()
            .pr_2()
            .flex_shrink_0()
            .text_sm()
            .child(div().flex_1().font_semibold().child("Connections"))
            .child(
                Button::new("refresh")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .accessibility_label("Refresh")
                    .tooltip_with_action("Refresh", &Refresh, Some(KEY_CONTEXT))
                    .disabled(self.selected(cx).is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_selected(cx))),
            )
            .child(
                Button::new("add-connection")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .accessibility_label("Add Connection…")
                    .tooltip_with_action("Add Connection…", &AddConnection, None)
                    .on_click(cx.listener(|this, _, window, cx| {
                        open_form(&this.connections, None, window, cx);
                    })),
            )
    }

    fn refresh_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(row) = self.selected(cx).cloned() {
            self.refresh(&row, cx);
        }
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        Empty::new()
            .header(
                EmptyHeader::new()
                    .title(EmptyTitle::new().child("No connections"))
                    .description(
                        EmptyDescription::new().child("Servers you add will appear here."),
                    ),
            )
            .content(
                EmptyContent::new().child(
                    Button::new("add-first-connection")
                        .label("Add Connection…")
                        .on_click(cx.listener(|this, _, window, cx| {
                            open_form(&this.connections, None, window, cx);
                        })),
                ),
            )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.connections.read(cx).list() {
            // Reading the file takes a moment. Saying "No connections" first
            // would be wrong for most starts.
            None => div().flex_1().into_any_element(),
            Some([]) => self.render_empty(cx).into_any_element(),
            Some(_) => {
                let explorer = cx.entity();
                let menu_explorer = cx.weak_entity();
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        tree(&self.tree, move |_, entry, _, _, cx| {
                            render_row(&explorer, entry, cx)
                        })
                        .context_menu(move |_, entry, menu, _, cx| {
                            let Some(explorer) = menu_explorer.upgrade() else {
                                return menu;
                            };
                            match explorer.read(cx).rows.get(&entry.item().id).cloned() {
                                Some(row) => build_menu(menu, &explorer, &row, cx),
                                None => menu,
                            }
                        }),
                    )
                    .into_any_element()
            }
        }
    }

    /// The whole text of a problem, because a row has room for a few words.
    fn render_problem(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let row = self.selected(cx)?;
        let Problem { title, message } =
            self.catalog(row.connection)?.read(cx).problem(&row.place)?;
        Some(
            div()
                .id("explorer-problem")
                .role(gpui_kit::Role::Group)
                .aria_label(*title)
                .test_support()
                .flex_shrink_0()
                .p_2()
                .child(Alert::error("alert", message.clone()).title(*title)),
        )
    }

    /// Says where the selected connection really leads after it was changed.
    fn render_outdated(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let row = self.selected(cx)?;
        let place = self.outdated(row.connection, cx)?.place();
        let title = "Old details in use";
        let message = format!(
            "The explorer is connected to {place}. Choose Reconnect from the menu of the \
             connection to use the new details."
        );
        Some(
            div()
                .id("explorer-outdated")
                .role(gpui_kit::Role::Group)
                .aria_label(title)
                .test_support()
                .flex_shrink_0()
                .p_2()
                .child(Alert::warning("alert", message).title(title)),
        )
    }
}

fn render_row(explorer: &Entity<Explorer>, entry: &TreeEntry, cx: &App) -> ListItem {
    let id = &entry.item().id;
    let item = ListItem::new(id.clone())
        .h_7()
        .mx_1p5()
        .rounded(cx.theme().radius)
        .py_0()
        .pr_2()
        .pl(rems(0.25 + entry.depth() as f32 * 0.75))
        .text_sm();
    let this = explorer.read(cx);
    let Some(row) = this.rows.get(id) else {
        return item;
    };
    let catalog = this.catalog(row.connection).map(|open| open.read(cx));
    let muted = cx.theme().muted_foreground;
    let name = div().flex_1().min_w_0().truncate().child(row.text.clone());
    let line = h_flex().w_full().gap_1p5();
    // Every row has room for an arrow and an icon, so that all names below the
    // same place line up.
    let slot = || h_flex().size_4().flex_shrink_0().justify_center();
    let arrow = match entry.is_expanded() {
        true => IconName::ChevronDown,
        false => IconName::ChevronRight,
    };
    let arrow = Icon::new(arrow).xsmall().text_color(muted);

    match &row.kind {
        RowKind::Place => {
            let is_connection = row.place == Place::Server;
            let busy = entry.is_expanded()
                && catalog.is_some_and(|catalog| {
                    catalog.is_listing(&row.place)
                        && !matches!(catalog.view(&row.place), View::Loading)
                });
            let incomplete = catalog.is_some_and(|catalog| catalog.warning(&row.place).is_some());
            let state = catalog.and_then(|catalog| match catalog.is_connected() {
                true => Some(cx.theme().success),
                false => catalog.problem(&Place::Server).map(|_| cx.theme().danger),
            });
            item.child(
                line.child(slot().child(arrow))
                    .child(slot().child(match is_connection {
                        true => {
                            let kind = this.kind(row.connection, cx);
                            let icon = kind.map_or_else(icons::database, icons::connection);
                            let connected = catalog.is_some_and(Catalog::is_connected);
                            let icon = icon.size_4().text_color(match connected {
                                true => cx.theme().sidebar_foreground,
                                false => muted,
                            });
                            // Not connected is normal and has no dot.
                            let dot = state.map(|color| {
                                div()
                                    .absolute()
                                    .right(px(-3.))
                                    .bottom(px(-2.))
                                    .size(px(8.))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(cx.theme().sidebar)
                                    .bg(color)
                            });
                            div()
                                .relative()
                                .child(icon)
                                .children(dot)
                                .into_any_element()
                        }
                        false => {
                            let icon = match (&row.place, entry.is_expanded()) {
                                (Place::Database(_), _) => icons::database(),
                                (_, true) => Icon::new(IconName::FolderOpen),
                                (_, false) => Icon::new(IconName::FolderClosed),
                            };
                            icon.small().text_color(muted).into_any_element()
                        }
                    }))
                    .child(name)
                    .when(busy, |line| line.child(Spinner::new().xsmall()))
                    .when(incomplete, |line| {
                        line.child(
                            Icon::new(IconName::TriangleAlert)
                                .xsmall()
                                .text_color(cx.theme().warning),
                        )
                    })
                    .when(is_connection, |line| {
                        line.child(row_menu(
                            format!("connection-menu-{}", row.connection).into(),
                            explorer,
                            row,
                        ))
                    }),
            )
        }
        RowKind::Object(_) => {
            let icon = match &row.place {
                Place::Folder(_, folder) => icons::object(*folder),
                _ => icons::database(),
            };
            let menu = row
                .table()
                .map(|_| row_menu(format!("menu-{id}").into(), explorer, row));
            // A sidebar is often too narrow for both.
            let whole = SharedString::from(format!("{}\n{}", row.text, row.detail));
            let opened = (explorer.downgrade(), row.clone());
            item.on_click(move |event, _, cx| {
                if event.click_count() == 2 {
                    let (explorer, row) = &opened;
                    // Fails only when the window is closing.
                    let _ = explorer.update(cx, |explorer, cx| explorer.open_collection(row, cx));
                }
            })
            .child({
                // How many rows a table has must stay readable. Of anything else the
                // name matters more.
                let is_table = menu.is_some();
                let has_detail = !row.detail.is_empty();
                let name = match is_table || !has_detail {
                    true => name,
                    false => div()
                        .flex_shrink_0()
                        .max_w(relative(0.75))
                        .truncate()
                        .child(row.text.clone()),
                };
                let detail = || {
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(muted)
                        .map(|detail| match is_table {
                            true => detail.max_w(relative(0.6)),
                            false => detail.flex_1().min_w_0().text_right(),
                        })
                        .child(row.detail.clone())
                };
                // Without the menu, which the tooltip would cover.
                let about = h_flex()
                    .id("object")
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .when(has_detail, |line| {
                        line.tooltip(move |window, cx| {
                            Tooltip::new(whole.clone()).build(window, cx)
                        })
                    })
                    .child(slot().when(entry.is_folder(), |slot| slot.child(arrow)))
                    .child(slot().child(icon.small().text_color(muted)))
                    .child(name)
                    .when(has_detail, |line| line.child(detail()));
                line.child(about).children(menu)
            })
        }
        RowKind::Loading => item.child(
            line.child(slot())
                .child(slot().child(Spinner::new().xsmall()))
                .child(name)
                .child(row_button(
                    "cancel-loading",
                    "Cancel",
                    explorer,
                    row,
                    |this, row, cx| {
                        this.cancel(row, cx);
                    },
                )),
        ),
        RowKind::Empty => item.child(line.child(slot()).child(slot()).child(name)),
        RowKind::Failed => {
            let connected = catalog.is_some_and(Catalog::is_connected);
            let again = match connected {
                true => "Retry",
                false => "Connect",
            };
            item.child(
                line.child(slot())
                    .child(
                        slot().child(
                            Icon::new(IconName::CircleX)
                                .small()
                                .text_color(cx.theme().danger),
                        ),
                    )
                    .child(name)
                    .child(row_button(
                        "retry",
                        again,
                        explorer,
                        row,
                        |this, row, cx| {
                            this.refresh(row, cx);
                        },
                    )),
            )
        }
    }
}

fn row_button(
    id: &'static str,
    label: &'static str,
    explorer: &Entity<Explorer>,
    row: &Row,
    action: impl Fn(&mut Explorer, &Row, &mut Context<Explorer>) + 'static,
) -> Button {
    let explorer = explorer.downgrade();
    let row = row.clone();
    Button::new(id)
        .ghost()
        .xsmall()
        .label(label)
        .on_click(move |_, _, cx| {
            // The row would take the click too.
            cx.stop_propagation();
            // Fails only when the window is closing.
            let _ = explorer.update(cx, |explorer, cx| action(explorer, &row, cx));
        })
}

/// The same commands as the context menu, where they can be seen.
fn row_menu(id: SharedString, explorer: &Entity<Explorer>, row: &Row) -> impl IntoElement + use<> {
    let explorer = explorer.downgrade();
    let label = format!("Commands for {}", row.text);
    let row = row.clone();
    div()
        // Opening the menu must not connect or expand the row.
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation()
        })
        .child(
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(IconName::Ellipsis)
                .accessibility_label(label)
                .dropdown_menu(move |menu, _, cx| match explorer.upgrade() {
                    Some(explorer) => build_menu(menu, &explorer, &row, cx),
                    None => menu,
                }),
        )
}

fn build_menu(menu: PopupMenu, explorer: &Entity<Explorer>, row: &Row, cx: &App) -> PopupMenu {
    let this = explorer.read(cx);
    let catalog = this.catalog(row.connection).map(|open| open.read(cx));
    let command = |label: &'static str, action: fn(&mut Explorer, &Row, &mut Context<Explorer>)| {
        let explorer = explorer.downgrade();
        let row = row.clone();
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let _ = explorer.update(cx, |explorer, cx| action(explorer, &row, cx));
        })
    };
    let Some(catalog) = catalog else {
        return menu
            .item(command("Connect", |this, row, cx| {
                this.connect(row.connection, cx)
            }))
            .separator()
            .item(edit_command(explorer, row))
            .item(delete_command(explorer, row));
    };
    let loading = catalog.is_loading(&row.place);
    let closed = !catalog.is_connected() && !loading;
    menu.when_some(row.table(), |menu, (folder, _)| {
        let rows = match folder {
            _ if catalog.connection().kind.has_documents() => "Show Documents",
            _ => "Select Top 100",
        };
        let connections = this.connections.read(cx);
        let can = connections.capabilities(catalog.connection().kind);
        let edits_rows = can.is_some_and(|can| can.edits_rows);
        menu.item(command(rows, |this, row, cx| this.open_table(row, cx)))
            .item(command("Design", |this, row, cx| {
                this.browse(row, Show::Design, cx)
            }))
            .when(folder.has_tables() && edits_rows, |menu| {
                menu.item(command("Edit Data", |this, row, cx| {
                    this.browse(row, Show::Editor, cx)
                }))
            })
            .separator()
    })
    .when(loading, |menu| {
        menu.item(command("Cancel loading", |this, row, cx| {
            this.cancel(row, cx)
        }))
    })
    .when(closed, |menu| {
        menu.item(command("Connect", |this, row, cx| this.refresh(row, cx)))
    })
    .when(catalog.is_connected(), |menu| {
        menu.item(
            command("Refresh", |this, row, cx| this.refresh(row, cx)).action(Box::new(Refresh)),
        )
    })
    .when(
        row.place == Place::Server && row.kind == RowKind::Place,
        |menu| {
            menu.when(catalog.is_connected(), |menu| {
                menu.item(command("Disconnect", |this, row, cx| {
                    this.disconnect(row.connection, cx);
                }))
            })
            .when(this.outdated(row.connection, cx).is_some(), |menu| {
                menu.item(command("Reconnect", |this, row, cx| {
                    this.connect(row.connection, cx);
                }))
            })
            .separator()
            .item(edit_command(explorer, row))
            .item(delete_command(explorer, row))
        },
    )
}

fn edit_command(explorer: &Entity<Explorer>, row: &Row) -> PopupMenuItem {
    let explorer = explorer.downgrade();
    let id = row.connection;
    PopupMenuItem::new("Edit…").on_click(move |_, window, cx| {
        let Some(explorer) = explorer.upgrade() else {
            return;
        };
        let explorer = explorer.read(cx);
        let connections = explorer.connections.clone();
        if let Some(connection) = explorer.saved(id, cx) {
            open_form(&connections, Some(connection), window, cx);
        }
    })
}

fn delete_command(explorer: &Entity<Explorer>, row: &Row) -> PopupMenuItem {
    let explorer = explorer.downgrade();
    let id = row.connection;
    PopupMenuItem::new("Delete…")
        .danger()
        .on_click(move |_, window, cx| {
            let Some(explorer) = explorer.upgrade() else {
                return;
            };
            let explorer = explorer.read(cx);
            let connections = explorer.connections.clone();
            if let Some(connection) = explorer.saved(id, cx) {
                confirm_delete(&connections, &connection, window, cx);
            }
        })
}

/// Asks first, because the password cannot be brought back.
fn confirm_delete(
    connections: &Entity<Connections>,
    connection: &SavedConnection,
    window: &mut Window,
    cx: &mut App,
) {
    let connections = connections.clone();
    let id = connection.id;
    let title = SharedString::from(format!("Delete “{}”?", connection.name));
    window.open_alert_dialog(cx, move |alert, _, _| {
        let connections = connections.clone();
        alert
            .title(title.clone())
            .description(
                "This also deletes its password from the system keychain. Nothing changes on \
                 the server.",
            )
            .show_cancel(true)
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                let delete = connections.update(cx, |connections, cx| connections.delete(id, cx));
                window
                    .spawn(cx, async move |cx| {
                        if let Err(error) = delete.await {
                            let _ = cx.update(|window, cx| {
                                window.push_notification(
                                    Notification::error(error).title("Connection not deleted"),
                                    cx,
                                );
                            });
                        }
                    })
                    .detach();
                true
            })
    });
}

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let notice = self.connections.read(cx).notice().cloned();
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh_selected(cx)))
            .child(self.render_header(cx))
            .when_some(notice, |this, notice| {
                this.child(
                    div()
                        .id("connections-notice")
                        .test_support()
                        .px_2()
                        .pb_2()
                        .child(Alert::warning("alert", notice).on_close(cx.listener(
                            |this, _, _, cx| {
                                this.connections
                                    .update(cx, |connections, cx| connections.dismiss_notice(cx));
                            },
                        ))),
                )
            })
            .child(self.render_list(cx))
            .children(self.render_outdated(cx))
            .children(self.render_problem(cx))
    }
}

#[cfg(test)]
mod tests;
