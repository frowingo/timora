//! What an open connection contains, loaded level by level.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::Duration,
};

use gpui_kit::{App, Context, Entity, SharedString, Task};
use timora_core::{
    Answer, Capabilities, DbObject, DriverError, Event, EventKind, Folder, FolderParent, Names,
    Reach, RequestHandle, RequestId, RowCount, Session, Table, TableRowCount,
};

use crate::connections::{Connections, Problem, SavedConnection};

/// How long the connection to one database stays open without work. Looking
/// around should not connect again for every refresh, but an open connection keeps
/// a database on Azure from pausing, which costs money.
pub(super) const IDLE: Duration = Duration::from_secs(60);

/// Something that can be expanded.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    Server,
    Database(String),
    /// A folder in a database, in another folder or below an object.
    Folder(Box<Place>, Folder),
    /// An object, with the folder that lists it.
    Object(Box<Place>, Table),
}

impl Place {
    pub fn database(&self) -> Option<&str> {
        match self {
            Self::Server => None,
            Self::Database(name) => Some(name),
            Self::Folder(parent, _) | Self::Object(parent, _) => parent.database(),
        }
    }

    pub fn folder(self, folder: Folder) -> Self {
        Self::Folder(Box::new(self), folder)
    }

    pub fn object(self, object: Table) -> Self {
        Self::Object(Box::new(self), object)
    }

    /// The place that contains this one.
    pub fn parent(&self) -> Option<Self> {
        match self {
            Self::Server => None,
            Self::Database(_) => Some(Self::Server),
            Self::Folder(parent, _) | Self::Object(parent, _) => Some((**parent).clone()),
        }
    }

    /// This place and those that contain it, from the inside.
    pub fn path(&self) -> impl Iterator<Item = Self> + use<> {
        std::iter::successors(Some(self.clone()), Self::parent)
    }

    fn is_within(&self, other: &Self) -> bool {
        self.path().any(|place| place == *other)
    }

    /// The object that the folder of this place is below, if it is.
    fn owner(&self) -> Option<&Table> {
        match self {
            Self::Folder(parent, _) => match &**parent {
                Self::Object(_, object) => Some(object),
                _ => None,
            },
            _ => None,
        }
    }

    /// Where its folders are, if it has some.
    fn as_parent(&self) -> Option<FolderParent> {
        match self {
            Self::Server => None,
            Self::Database(_) => Some(FolderParent::Database),
            Self::Folder(_, folder) => Some(FolderParent::Folder(*folder)),
            Self::Object(parent, _) => match &**parent {
                Self::Folder(_, folder) => Some(FolderParent::ObjectIn(*folder)),
                _ => None,
            },
        }
    }
}

pub enum Contents {
    Databases(Vec<String>),
    Folders(&'static [Folder]),
    Objects(Vec<Item>),
}

/// An object in the list of a folder.
pub struct Item {
    pub object: Table,
    /// The name to show.
    pub label: SharedString,
    /// A few words about it. Can be empty.
    pub detail: SharedString,
    /// `None` until the server has answered, or if it has no estimate.
    pub rows: Option<RowCount>,
}

/// A name for a query that is being written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownName {
    /// To write in front of it.
    pub schema: Option<String>,
    pub name: String,
    /// The type of a column, or its table. Can be empty.
    pub detail: SharedString,
}

/// A place that has been expanded.
#[derive(Default)]
struct Level {
    expanded: bool,
    /// It was expanded before. A list that only the search asked for can be old by the
    /// time the user looks at it, so then it is loaded again.
    seen: bool,
    /// The list being loaded. Dropping it cancels the request.
    request: Option<Pending>,
    /// Stays while the list is loaded again.
    contents: Option<Result<Contents, Problem>>,
    /// What is missing from the contents, such as the row counts.
    warning: Option<Problem>,
}

/// A list being loaded. Dropping it cancels the request.
enum Pending {
    /// Sent when the connection to its database is open.
    Waiting,
    Sent(RequestHandle),
    /// On a connection that exists only for this.
    Elsewhere {
        _task: Task<()>,
    },
}

/// The connection to one database, on a server where each needs its own.
/// Dropping it closes the connection.
struct DatabaseLink {
    /// `None` while the password is being read.
    session: Option<Session>,
    connecting: Option<RequestHandle>,
    connected: bool,
    /// Only the search needs it, for one list after another of many databases.
    brief: bool,
    /// Closes the connection when it has had nothing to do for a while.
    closing: Option<Task<()>>,
    _events: Task<()>,
}

/// How much the search looks through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Searched {
    /// What is loaded.
    Loaded,
    /// What the open connection can see.
    Reachable,
    /// Also databases that need a connection of their own. That can wake up one that
    /// sleeps and costs money when it is awake, so the user has to choose it.
    Everything,
}

enum Link {
    Connecting,
    Open,
    /// It could not be opened, or it was lost.
    Closed(Problem),
}

/// What to show below an expanded place.
pub enum View<'a> {
    Loading,
    Failed(&'a Problem),
    Contents(&'a Contents),
}

/// One open connection of the explorer. Dropping it closes the connection.
///
/// A session runs one request at a time, so a slow count would hold up the next
/// list. Counts therefore wait until no list is loading, and one that is
/// running is cancelled and repeated later when a list is needed.
pub struct Catalog {
    connection: SavedConnection,
    connections: Entity<Connections>,
    /// `None` if this version does not know the database. It never opens.
    capabilities: Option<Capabilities>,
    link: Link,
    levels: HashMap<Place, Level>,
    /// Places whose tables still need row counts.
    uncounted: VecDeque<Place>,
    counting: Option<(Place, RequestHandle)>,
    connecting: Option<RequestHandle>,
    session: Option<Session>,
    events: Task<()>,
    /// The database of `session`, and what `session` can see.
    database: Option<String>,
    reach: Reach,
    /// The connections to other databases, if `session` cannot see them.
    others: HashMap<String, DatabaseLink>,
    searched: Searched,
    /// The databases that a query being written is for. Their connections stay open for a
    /// while, because the next name will be needed soon.
    written_for: HashSet<String>,
    /// The folders that the search still needs. They are loaded one at a time, after what
    /// the user wants to see.
    unsearched: VecDeque<Place>,
}

impl Catalog {
    /// Starts connecting. Without `show` the sidebar does not expand it.
    pub fn open(
        connection: SavedConnection,
        connections: Entity<Connections>,
        show: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut catalog = Self {
            capabilities: connections.read(cx).capabilities(connection.kind),
            connection,
            connections,
            link: Link::Connecting,
            levels: HashMap::new(),
            uncounted: VecDeque::new(),
            counting: None,
            connecting: None,
            session: None,
            events: Task::ready(()),
            database: None,
            reach: Reach::Server,
            others: HashMap::new(),
            searched: Searched::Loaded,
            written_for: HashSet::new(),
            unsearched: VecDeque::new(),
        };
        catalog.connect(cx);
        if !show {
            catalog.collapse(&Place::Server, cx);
        }
        catalog
    }

    pub fn is_connected(&self) -> bool {
        matches!(self.link, Link::Open)
    }

    /// Neither open nor being opened.
    pub fn is_closed(&self) -> bool {
        matches!(self.link, Link::Closed(_))
    }

    /// The details it was opened with.
    pub fn connection(&self) -> &SavedConnection {
        &self.connection
    }

    /// Takes over a change that does not concern the open session, such as
    /// another name.
    pub fn follow(&mut self, connection: SavedConnection) {
        self.connection = connection;
    }

    pub fn is_expanded(&self, place: &Place) -> bool {
        self.levels.get(place).is_some_and(|level| level.expanded)
    }

    /// Whether there is something to cancel: the connection attempt, the list
    /// or the row counts.
    pub fn is_loading(&self, place: &Place) -> bool {
        self.is_listing(place)
            || self.uncounted.contains(place)
            || self
                .counting
                .as_ref()
                .is_some_and(|(counting, _)| counting == place)
    }

    /// Whether the connection attempt or the list is under way.
    pub fn is_listing(&self, place: &Place) -> bool {
        (*place == Place::Server && matches!(self.link, Link::Connecting))
            || self
                .levels
                .get(place)
                .is_some_and(|level| level.request.is_some())
    }

    /// Whether a place waits for the connection to its own database.
    pub fn is_connecting(&self, place: &Place) -> bool {
        self.levels
            .get(place)
            .is_some_and(|level| matches!(level.request, Some(Pending::Waiting)))
    }

    pub fn view(&self, place: &Place) -> View<'_> {
        match &self.link {
            Link::Connecting => View::Loading,
            Link::Closed(problem) => View::Failed(problem),
            Link::Open => match self
                .levels
                .get(place)
                .and_then(|level| level.contents.as_ref())
            {
                None => View::Loading,
                Some(Err(problem)) => View::Failed(problem),
                Some(Ok(contents)) => View::Contents(contents),
            },
        }
    }

    /// What the user should know about a place, including what is missing from its list.
    pub fn problem(&self, place: &Place) -> Option<&Problem> {
        match self.view(place) {
            View::Failed(problem) => Some(problem),
            _ => self.warning(place),
        }
    }

    pub fn warning(&self, place: &Place) -> Option<&Problem> {
        self.levels.get(place)?.warning.as_ref()
    }

    /// The folders that list objects with rows, database by database.
    fn table_folders(&self, cx: &App) -> impl Iterator<Item = Place> + use<'_> {
        let connections = self.connections.read(cx);
        let folders = connections.folders(self.connection.kind, FolderParent::Database);
        let server = self.levels.get(&Place::Server);
        let databases = match server.and_then(|server| server.contents.as_ref()) {
            Some(Ok(Contents::Databases(names))) => names.as_slice(),
            _ => &[],
        };
        databases.iter().flat_map(|name| {
            let folders = folders.iter().filter(|folder| folder.has_rows());
            folders.map(|folder| Place::Database(name.clone()).folder(*folder))
        })
    }

    /// Every object with rows that is loaded, with its folder.
    pub fn tables(&self, cx: &App) -> Vec<(Place, &Item)> {
        let mut found = Vec::new();
        for place in self.table_folders(cx) {
            let level = self.levels.get(&place);
            if let Some(Ok(Contents::Objects(items))) =
                level.and_then(|level| level.contents.as_ref())
            {
                found.extend(items.iter().map(|item| (place.clone(), item)));
            }
        }
        found
    }

    /// Loads what the search needs, without showing it in the sidebar.
    pub fn search(&mut self, searched: Searched, cx: &mut Context<Self>) {
        self.searched = self.searched.max(searched);
        let server = self.levels.get(&Place::Server);
        let is_known =
            server.is_some_and(|level| level.contents.is_some() || level.request.is_some());
        if self.searched > Searched::Loaded && self.is_connected() && !is_known {
            self.load(&Place::Server, cx);
        }
        self.queue_search(cx);
        self.count_next(cx);
        cx.notify();
    }

    fn queue_search(&mut self, cx: &App) {
        let missing = self.table_folders(cx).filter(|place| match self.searched {
            Searched::Loaded => false,
            Searched::Reachable => self.other_database(place).is_none() && !self.is_loaded(place),
            Searched::Everything => !self.is_loaded(place),
        });
        self.unsearched = missing.collect();
    }

    fn is_loaded(&self, place: &Place) -> bool {
        let level = self.levels.get(place);
        level.is_some_and(|level| matches!(level.contents, Some(Ok(_))))
    }

    /// How many databases the search waits for.
    pub fn databases_to_search(&self) -> usize {
        if matches!(self.link, Link::Connecting) {
            return 1;
        }
        let loading = self
            .levels
            .iter()
            .filter(|(_, level)| level.request.is_some());
        let waiting = self
            .unsearched
            .iter()
            .chain(loading.map(|(place, _)| place));
        let databases: HashSet<_> = waiting.filter_map(Place::database).collect();
        databases.len()
    }

    /// How many databases have lists that could not be loaded.
    pub fn databases_not_searched(&self, cx: &App) -> usize {
        let failed = self.table_folders(cx).filter(|place| {
            let level = self.levels.get(place);
            level.is_some_and(|level| matches!(level.contents, Some(Err(_))))
        });
        let databases = failed.filter_map(|place| place.database().map(str::to_owned));
        databases.collect::<HashSet<_>>().len()
    }

    /// How many databases are only searched if the user wants it.
    pub fn databases_to_offer(&self, cx: &App) -> usize {
        if !self.is_connected() || self.searched == Searched::Everything {
            return 0;
        }
        let places = self.table_folders(cx);
        let places =
            places.filter(|place| self.other_database(place).is_some() && !self.is_loaded(place));
        let databases = places.filter_map(|place| place.database().map(str::to_owned));
        databases.collect::<HashSet<_>>().len()
    }

    /// The names that fit at a place of a query, as far as they are known. `None` until
    /// the lists have arrived, which this asks for.
    pub fn names(
        &mut self,
        database: Option<&str>,
        names: &Names,
        cx: &mut Context<Self>,
    ) -> Option<Vec<KnownName>> {
        match self.link {
            Link::Connecting => return None,
            Link::Closed(_) => return Some(Vec::new()),
            Link::Open => {}
        }
        // The server says which one it is right after connecting.
        let Some(database) = database.or(self.database.as_deref()).map(str::to_owned) else {
            return Some(Vec::new());
        };
        self.written_for.insert(database.clone());
        let connections = self.connections.read(cx);
        let folders = connections.folders(self.connection.kind, FolderParent::Database);
        let folders = folders.iter().filter(|folder| folder.has_rows());
        let parent = Place::Database(database.clone());
        let folders: Vec<_> = folders
            .map(|folder| parent.clone().folder(*folder))
            .collect();
        if !self.have_loaded(&folders, cx) {
            return None;
        }
        let tables = folders.iter().flat_map(|folder| {
            let objects = self.objects(folder).iter();
            objects.map(move |item| (folder, &item.object))
        });
        let default_schema = self.capabilities.and_then(|can| can.default_schema);
        let same = |left: &str, right: &str| left.to_lowercase() == right.to_lowercase();
        // Where there are no schemas, the database stands in their place.
        let is_in = |table: &Table, schema: &str| {
            same(table.schema.as_deref().unwrap_or(&database), schema)
        };
        let wanted = match names {
            Names::Tables {
                schema: Some(schema),
            } => {
                let tables = tables.filter(|(_, table)| is_in(table, schema));
                let found = tables.map(|(_, table)| KnownName {
                    schema: None,
                    name: table.name.clone(),
                    detail: SharedString::default(),
                });
                return Some(found.collect());
            }
            Names::Tables { schema: None } => {
                let found = tables.map(|(_, table)| KnownName {
                    schema: table
                        .schema
                        .clone()
                        .filter(|schema| Some(schema.as_str()) != default_schema),
                    name: table.name.clone(),
                    detail: SharedString::default(),
                });
                return Some(found.collect());
            }
            Names::Columns(wanted) => wanted,
        };
        let tables: Vec<_> = tables.collect();
        let wanted = wanted.iter().filter_map(|wanted| {
            let named = tables.iter().filter(|(_, table)| {
                let schema = wanted.schema.as_deref().or(default_schema);
                same(&table.name, &wanted.name) && schema.is_none_or(|schema| is_in(table, schema))
            });
            // Some servers have names that differ only in case.
            let (folder, table) = named.max_by_key(|(_, table)| table.name == wanted.name)?;
            Some(((*folder).clone(), (*table).clone()))
        });
        let connections = self.connections.read(cx);
        let wanted = wanted.filter(|(folder, _)| {
            let Place::Folder(_, folder) = folder else {
                return false;
            };
            let parent = FolderParent::ObjectIn(*folder);
            let below = connections.folders(self.connection.kind, parent);
            below.contains(&Folder::Columns)
        });
        let wanted: Vec<_> = wanted
            .map(|(folder, table)| {
                let name = table.name.clone();
                (name, folder.object(table).folder(Folder::Columns))
            })
            .collect();
        let places: Vec<_> = wanted.iter().map(|(_, place)| place.clone()).collect();
        if !self.have_loaded(&places, cx) {
            return None;
        }
        let found = wanted.iter().flat_map(|(table, place)| {
            self.objects(place).iter().map(|item| KnownName {
                schema: None,
                name: item.object.name.clone(),
                detail: match wanted.len() {
                    1 => item.detail.clone(),
                    _ => table.into(),
                },
            })
        });
        Some(found.collect())
    }

    /// Whether these lists are there or cannot be had. Asks for those that are missing.
    fn have_loaded(&mut self, places: &[Place], cx: &mut Context<Self>) -> bool {
        let mut have_loaded = true;
        for place in places {
            let level = self.levels.get(place);
            if level.is_some_and(|level| level.contents.is_some()) {
                continue;
            }
            have_loaded = false;
            if level.is_none_or(|level| level.request.is_none()) {
                self.load(place, cx);
            }
        }
        have_loaded
    }

    fn objects(&self, place: &Place) -> &[Item] {
        let level = self.levels.get(place);
        match level.and_then(|level| level.contents.as_ref()) {
            Some(Ok(Contents::Objects(items))) => items,
            _ => &[],
        }
    }

    /// Shows a place and loads it if needed. After a failure this tries again.
    pub fn expand(&mut self, place: &Place, cx: &mut Context<Self>) {
        let level = self.levels.entry(place.clone()).or_default();
        level.expanded = true;
        let is_new = !std::mem::replace(&mut level.seen, true);
        let needs_list =
            level.request.is_none() && (is_new || !matches!(level.contents, Some(Ok(_))));
        match self.link {
            Link::Closed(_) => self.connect(cx),
            Link::Open if needs_list => self.load(place, cx),
            _ => {}
        }
        cx.notify();
    }

    pub fn collapse(&mut self, place: &Place, cx: &mut Context<Self>) {
        if let Some(level) = self.levels.get_mut(place) {
            level.expanded = false;
        }
        cx.notify();
    }

    /// Loads a place and everything visible below it again. What is hidden is
    /// forgotten and loads when it is expanded.
    pub fn refresh(&mut self, place: &Place, cx: &mut Context<Self>) {
        if !self.is_connected() {
            if matches!(self.link, Link::Closed(_)) {
                self.connect(cx);
            }
            return;
        }
        let below = self.levels.keys();
        let below = below.filter(|other| *other != place && other.is_within(place));
        let places: Vec<_> = [place].into_iter().chain(below).cloned().collect();
        for place in places {
            if place.path().all(|place| self.is_expanded(&place)) {
                self.load(&place, cx);
            } else {
                self.forget(&place);
            }
        }
        self.close_idle(cx);
        cx.notify();
    }

    /// Stops loading a place. Without an earlier list it is collapsed.
    pub fn cancel(&mut self, place: &Place, cx: &mut Context<Self>) {
        self.uncounted.retain(|uncounted| uncounted != place);
        self.counting.take_if(|(counting, _)| counting == place);
        if let Some(level) = self.levels.get_mut(place)
            && level.request.take().is_some()
            && level.contents.is_none()
        {
            level.expanded = false;
        }
        self.count_next(cx);
        cx.notify();
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        self.close();
        self.link = Link::Connecting;
        self.levels.entry(Place::Server).or_default().expanded = true;
        let opening = self
            .connections
            .update(cx, |connections, cx| connections.open(&self.connection, cx));
        // Replacing the task drops the events of the previous session.
        self.events = cx.spawn(async move |this, cx| {
            let mut events = match opening.await {
                Ok((session, request, events)) => {
                    let _ = this.update(cx, |this, _| {
                        this.session = Some(session);
                        this.connecting = Some(request);
                    });
                    events
                }
                Err(problem) => {
                    let _ = this.update(cx, |this, cx| this.fail(problem, cx));
                    return;
                }
            };
            while let Some(event) = events.recv().await {
                if this.update(cx, |this, cx| this.receive(event, cx)).is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                // A failed attempt has already said why.
                if this.is_connected() {
                    this.fail(Problem::from(&DriverError::connection_lost()), cx);
                }
            });
        });
        cx.notify();
    }

    fn fail(&mut self, problem: Problem, cx: &mut Context<Self>) {
        self.close();
        self.link = Link::Closed(problem);
        cx.notify();
    }

    /// Drops the session and its requests. Lists stay, so that connecting again
    /// brings back what was expanded.
    fn close(&mut self) {
        self.session = None;
        self.connecting = None;
        self.others.clear();
        self.counting = None;
        self.uncounted.clear();
        self.unsearched.clear();
        for level in self.levels.values_mut() {
            level.request = None;
        }
    }

    fn receive(&mut self, event: Event, cx: &mut Context<Self>) {
        let result = match event.kind {
            EventKind::DatabaseChanged(name) => {
                self.database = Some(name);
                return;
            }
            EventKind::Query(_) => return,
            EventKind::Finished(result) => result,
        };
        let answers = |request: &RequestHandle| request.id() == event.request;

        if self
            .connecting
            .take_if(|request| answers(request))
            .is_some()
        {
            match result {
                Ok(answer) => {
                    if let Answer::Connected(reach) = answer {
                        self.reach = reach;
                    }
                    self.link = Link::Open;
                    self.refresh(&Place::Server, cx);
                    self.search(Searched::Loaded, cx);
                }
                Err(error) => self.fail(Problem::from(&error), cx),
            }
            return;
        }
        self.receive_answer(event.request, result, cx);
    }

    /// Takes the answer to a list or to row counts, from any connection.
    fn receive_answer(
        &mut self,
        id: RequestId,
        result: Result<Answer, DriverError>,
        cx: &mut Context<Self>,
    ) {
        let answers = |request: &RequestHandle| request.id() == id;
        if let Some((place, _)) = self.counting.take_if(|(_, request)| answers(request)) {
            self.show_counts(&place, result);
        } else if let Some(place) = self
            .levels
            .iter()
            .find(|(_, level)| {
                matches!(&level.request, Some(Pending::Sent(request)) if answers(request))
            })
            .map(|(place, _)| place.clone())
        {
            self.show_list(&place, result, cx);
        }
        self.count_next(cx);
        cx.notify();
    }

    /// The database that needs a connection of its own to show this place.
    fn other_database<'a>(&self, place: &'a Place) -> Option<&'a str> {
        let same = |database: &&str| {
            let current = self.database.as_deref();
            current.is_some_and(|current| current.to_lowercase() == database.to_lowercase())
        };
        match self.reach {
            Reach::Server => None,
            Reach::Database { .. } => place.database().filter(|database| !same(database)),
        }
    }

    /// The session that can show this place, if it is connected.
    fn session_for(&self, place: &Place) -> Option<&Session> {
        match self.other_database(place) {
            None => self.session.as_ref(),
            Some(database) => {
                let link = self.others.get(database)?;
                link.session.as_ref().filter(|_| link.connected)
            }
        }
    }

    /// Connects to a database, unless that is done or under way.
    fn connect_to(&mut self, database: &str, cx: &mut Context<Self>) {
        if self.others.contains_key(database) {
            return;
        }
        let mut connection = self.connection.clone();
        connection.database = Some(database.to_owned());
        let opening = self
            .connections
            .update(cx, |connections, cx| connections.open(&connection, cx));
        let mut below = self.levels.iter();
        let brief = !self.written_for.contains(database)
            && !below.any(|(place, level)| level.expanded && place.database() == Some(database));
        let name = database.to_owned();
        let events = cx.spawn(async move |this, cx| {
            let mut events = match opening.await {
                Ok((session, request, events)) => {
                    let _ = this.update(cx, |this, _| {
                        if let Some(link) = this.others.get_mut(&name) {
                            link.session = Some(session);
                            link.connecting = Some(request);
                        }
                    });
                    events
                }
                Err(problem) => {
                    let _ = this.update(cx, |this, cx| this.lose(&name, &problem, cx));
                    return;
                }
            };
            while let Some(event) = events.recv().await {
                let received = this.update(cx, |this, cx| this.receive_from(&name, event, cx));
                if received.is_err() {
                    return;
                }
            }
            // The server ends connections that do nothing for long. The next
            // request opens another one.
            let lost = Problem::from(&DriverError::connection_lost());
            let _ = this.update(cx, |this, cx| this.lose(&name, &lost, cx));
        });
        self.others.insert(
            database.to_owned(),
            DatabaseLink {
                session: None,
                connecting: None,
                connected: false,
                brief,
                closing: None,
                _events: events,
            },
        );
    }

    fn receive_from(&mut self, database: &str, event: Event, cx: &mut Context<Self>) {
        let EventKind::Finished(result) = event.kind else {
            return;
        };
        let connected = self.others.get_mut(database).is_some_and(|link| {
            let connecting = link.connecting.as_ref();
            let answers = connecting.is_some_and(|request| request.id() == event.request);
            link.connected |= answers && result.is_ok();
            answers
        });
        if !connected {
            self.receive_answer(event.request, result, cx);
            return;
        }
        if let Err(error) = result {
            self.lose(database, &Problem::from(&error), cx);
            return;
        }
        let waiting: Vec<_> = self
            .levels
            .iter()
            .filter(|(place, level)| {
                place.database() == Some(database)
                    && matches!(level.request, Some(Pending::Waiting))
            })
            .map(|(place, _)| place.clone())
            .collect();
        for place in waiting {
            self.load(&place, cx);
        }
        self.count_next(cx);
        cx.notify();
    }

    /// Closes the connection to one database and says why on everything that
    /// waited for it. The rest of the server goes on.
    fn lose(&mut self, database: &str, problem: &Problem, cx: &mut Context<Self>) {
        self.others.remove(database);
        for (place, level) in &mut self.levels {
            if place.database() == Some(database) && level.request.take().is_some() {
                level.contents = Some(Err(problem.clone()));
            }
        }
        let below = |place: &Place| place.database() == Some(database);
        let counting = self.counting.take_if(|(place, _)| below(place));
        let uncounted = self.uncounted.iter().filter(|place| below(place)).cloned();
        let without_counts: Vec<_> = uncounted.chain(counting.map(|(place, _)| place)).collect();
        for place in without_counts {
            if let Some(level) = self.levels.get_mut(&place) {
                level.warning = Some(no_counts(problem.message.clone()));
            }
        }
        self.uncounted.retain(|place| !below(place));
        self.count_next(cx);
        cx.notify();
    }

    /// Closes connections to other databases that have nothing to do: at once
    /// if they are not open yet, as after a cancellation, or else in a while.
    fn close_idle(&mut self, cx: &mut Context<Self>) {
        let (levels, uncounted, counting) = (&self.levels, &self.uncounted, &self.counting);
        let written_for = &self.written_for;
        self.others.retain(|database, link| {
            let below = |place: &Place| place.database() == Some(database);
            let is_busy = uncounted.iter().any(below)
                || counting.as_ref().is_some_and(|(place, _)| below(place))
                || levels
                    .iter()
                    .any(|(place, level)| below(place) && level.request.is_some());
            if is_busy {
                link.closing = None;
            } else if link.connected && link.closing.is_none() {
                let database = database.clone();
                link.closing = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(IDLE).await;
                    let _ = this.update(cx, |this, _| this.others.remove(&database));
                }));
            }
            let is_shown = || {
                levels
                    .iter()
                    .any(|(place, level)| below(place) && level.expanded)
            };
            let is_brief = link.brief && !written_for.contains(database) && !is_shown();
            is_busy || link.connected && !is_brief
        });
    }

    fn show_list(
        &mut self,
        place: &Place,
        result: Result<Answer, DriverError>,
        cx: &mut Context<Self>,
    ) {
        let contents = match result {
            Ok(Answer::Databases(names)) => Ok(Contents::Databases(names)),
            Ok(Answer::Tables(tables)) => {
                let items = tables.into_iter().map(|table| (table, String::new()));
                Ok(Contents::Objects(self.items(place, items)))
            }
            Ok(Answer::Objects(objects)) => {
                let items = objects.into_iter().map(|object| {
                    let DbObject {
                        schema,
                        name,
                        detail,
                    } = object;
                    (Table { schema, name }, detail)
                });
                Ok(Contents::Objects(self.items(place, items)))
            }
            Ok(_) => Err(Problem::unexpected_answer()),
            Err(error) => Err(Problem::from(&error)),
        };
        let is_gone = |other: &Place| match (&contents, other) {
            (Ok(Contents::Databases(names)), Place::Database(name)) => !names.contains(name),
            (Ok(Contents::Objects(items)), Place::Object(parent, object)) => {
                **parent == *place && !items.iter().any(|item| item.object == *object)
            }
            _ => false,
        };
        let gone = self.levels.keys();
        let gone = gone.filter(|other| other.path().any(|place| is_gone(&place)));
        for place in gone.cloned().collect::<Vec<_>>() {
            self.forget(&place);
        }
        let has_tables = matches!(place, Place::Folder(_, folder) if folder.has_tables())
            && matches!(&contents, Ok(Contents::Objects(items)) if !items.is_empty());
        let is_expanded = self.is_expanded(place);
        if has_tables
            && is_expanded
            && self
                .capabilities
                .is_some_and(|can| can.estimated_row_counts)
        {
            self.uncounted.push_back(place.clone());
        }
        if let Some(level) = self.levels.get_mut(place) {
            level.request = None;
            level.contents = Some(contents);
        }
        if *place == Place::Server {
            self.queue_search(cx);
        }
    }

    fn show_counts(&mut self, place: &Place, result: Result<Answer, DriverError>) {
        let Some(level) = self.levels.get_mut(place) else {
            return;
        };
        let counts = match result {
            Ok(Answer::RowCounts(counts)) => counts,
            Ok(_) => {
                level.warning = Some(Problem::unexpected_answer());
                return;
            }
            Err(error) => {
                level.warning = Some(no_counts(error.message.into()));
                return;
            }
        };
        let counts: HashMap<Table, RowCount> = counts
            .into_iter()
            .map(|TableRowCount { table, rows }| (table, rows))
            .collect();
        if let Some(Ok(Contents::Objects(items))) = &mut level.contents {
            for item in items {
                item.rows = counts.get(&item.object).copied();
            }
        }
    }

    /// What a folder lists, in the order to show it.
    fn items(&self, place: &Place, objects: impl Iterator<Item = (Table, String)>) -> Vec<Item> {
        let default_schema = self.capabilities.and_then(|can| can.default_schema);
        let items = objects.map(|(object, detail)| Item {
            label: object.label(default_schema).into(),
            detail: detail.into(),
            object,
            rows: None,
        });
        let mut items: Vec<_> = items.collect();
        // Below an object the order means something, such as that of the columns.
        if place.owner().is_none() {
            items.sort_by_cached_key(|item| (item.label.to_lowercase(), item.label.clone()));
        }
        items
    }

    /// The folders at a place that needs no request, because every one has the same.
    fn folders_at(&self, place: &Place, cx: &Context<Self>) -> Option<&'static [Folder]> {
        let connections = self.connections.read(cx);
        let folders = connections.folders(self.connection.kind, place.as_parent()?);
        let is_list = matches!(place, Place::Folder(..)) && folders.is_empty();
        (!is_list).then_some(folders)
    }

    /// Asks for the list of a place, ahead of any row counts.
    fn load(&mut self, place: &Place, cx: &mut Context<Self>) {
        if let Some(folders) = self.folders_at(place, cx) {
            let level = self.levels.entry(place.clone()).or_default();
            level.contents = Some(Ok(Contents::Folders(folders)));
            return;
        }
        let level = self.levels.entry(place.clone()).or_default();
        level.contents.take_if(|contents| contents.is_err());
        level.warning = None;
        level.request = None;
        self.uncounted.retain(|uncounted| uncounted != place);
        if let Some((counting, _)) = self.counting.take()
            && counting != *place
        {
            self.uncounted.push_front(counting);
        }
        let request = match (&self.reach, place) {
            (
                Reach::Database {
                    list_from: Some(database),
                },
                Place::Server,
            ) => self.list_from(database.clone(), cx),
            _ => self.request(place, cx),
        };
        if let Some(level) = self.levels.get_mut(place) {
            level.request = request;
        }
        self.close_idle(cx);
    }

    fn request(&mut self, place: &Place, cx: &mut Context<Self>) -> Option<Pending> {
        let Some(session) = self.session_for(place) else {
            let database = self.other_database(place)?;
            self.connect_to(database, cx);
            return Some(Pending::Waiting);
        };
        Some(Pending::Sent(match (place, place.database()) {
            (Place::Folder(_, folder), Some(database)) if folder.has_tables() => {
                session.list_tables(database)
            }
            (Place::Folder(_, folder), Some(database)) => {
                session.list_objects(database, place.owner().cloned(), *folder)
            }
            (Place::Server, _) => session.list_databases(),
            // These have the same folders everywhere.
            (Place::Database(_) | Place::Object(..) | Place::Folder(..), _) => return None,
        }))
    }

    /// Lists the databases from the one that knows them all. The user may not
    /// be allowed to open it. Then the current one is all there is to show.
    fn list_from(&self, database: String, cx: &mut Context<Self>) -> Option<Pending> {
        let listing = self.connections.update(cx, |connections, cx| {
            connections.list_from(&self.connection, database.clone(), cx)
        });
        let task = cx.spawn(async move |this, cx| {
            let result = listing.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(names) => {
                        this.show_list(&Place::Server, Ok(Answer::Databases(names)), cx);
                    }
                    Err(Problem { message, .. }) => {
                        let request = this.request(&Place::Server, cx);
                        if let Some(level) = this.levels.get_mut(&Place::Server) {
                            level.request = request;
                            level.warning = Some(Problem {
                                title: "Other databases are not listed",
                                message: format!(
                                    "The list is in the database “{database}”, which could not be \
                                     opened. To use another database, enter it in the \
                                     connection. {message}"
                                )
                                .into(),
                            });
                        }
                    }
                }
                this.count_next(cx);
                cx.notify();
            });
        });
        Some(Pending::Elsewhere { _task: task })
    }

    /// Goes on with what waits until no list is loading: what the search needs, and then
    /// the row counts.
    fn count_next(&mut self, cx: &mut Context<Self>) {
        let mut listing = self.levels.values().any(|level| level.request.is_some());
        while !listing && let Some(place) = self.unsearched.pop_front() {
            if !self.is_loaded(&place) {
                self.load(&place, cx);
                let level = self.levels.get(&place);
                listing = level.is_some_and(|level| level.request.is_some());
            }
        }
        if !listing
            && self.counting.is_none()
            && let Some(place) = self.uncounted.front().cloned()
        {
            match (self.session_for(&place), place.database()) {
                (Some(session), Some(database)) => {
                    let request = session.estimate_row_counts(database);
                    self.uncounted.pop_front();
                    self.counting = Some((place, request));
                }
                // It ended in the meantime. This continues when there is another.
                (None, _) => {
                    if let Some(database) = self.other_database(&place) {
                        self.connect_to(database, cx);
                    }
                }
                (_, None) => {}
            }
        }
        self.close_idle(cx);
    }

    /// Drops a place with its requests.
    fn forget(&mut self, place: &Place) {
        self.levels.remove(place);
        self.uncounted.retain(|uncounted| uncounted != place);
        self.counting.take_if(|(counting, _)| counting == place);
    }
}

fn no_counts(message: SharedString) -> Problem {
    Problem {
        title: "Row counts are not available",
        message,
    }
}
