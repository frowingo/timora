//! What an open connection contains, loaded level by level.

use std::{
    collections::{HashMap, VecDeque},
    time::Duration,
};

use gpui_kit::{Context, Entity, SharedString, Task};
use timora_core::{
    Answer, Capabilities, DriverError, Event, EventKind, Reach, RequestHandle, RequestId, RowCount,
    Session, Table, TableRowCount,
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
}

impl Place {
    pub fn database(&self) -> Option<&str> {
        match self {
            Self::Server => None,
            Self::Database(name) => Some(name),
        }
    }
}

pub enum Contents {
    Databases(Vec<String>),
    Tables(Vec<CountedTable>),
}

pub struct CountedTable {
    pub table: Table,
    /// The name to show.
    pub label: SharedString,
    /// `None` until the server has answered, or if it has no estimate.
    pub rows: Option<RowCount>,
}

/// A place that has been expanded.
#[derive(Default)]
struct Folder {
    expanded: bool,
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
    /// Closes the connection when it has had nothing to do for a while.
    closing: Option<Task<()>>,
    _events: Task<()>,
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
    folders: HashMap<Place, Folder>,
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
}

impl Catalog {
    /// Starts connecting.
    pub fn open(
        connection: SavedConnection,
        connections: Entity<Connections>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut catalog = Self {
            capabilities: connections.read(cx).capabilities(connection.kind),
            connection,
            connections,
            link: Link::Connecting,
            folders: HashMap::new(),
            uncounted: VecDeque::new(),
            counting: None,
            connecting: None,
            session: None,
            events: Task::ready(()),
            database: None,
            reach: Reach::Server,
            others: HashMap::new(),
        };
        catalog.connect(cx);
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
        self.folders
            .get(place)
            .is_some_and(|folder| folder.expanded)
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
                .folders
                .get(place)
                .is_some_and(|folder| folder.request.is_some())
    }

    /// Whether a place waits for the connection to its own database.
    pub fn is_connecting(&self, place: &Place) -> bool {
        self.folders
            .get(place)
            .is_some_and(|folder| matches!(folder.request, Some(Pending::Waiting)))
    }

    pub fn view(&self, place: &Place) -> View<'_> {
        match &self.link {
            Link::Connecting => View::Loading,
            Link::Closed(problem) => View::Failed(problem),
            Link::Open => match self
                .folders
                .get(place)
                .and_then(|folder| folder.contents.as_ref())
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
        self.folders.get(place)?.warning.as_ref()
    }

    /// Every table that is loaded, database by database.
    pub fn tables(&self) -> impl Iterator<Item = (&str, &CountedTable)> {
        let server = self.folders.get(&Place::Server);
        let databases = match server.and_then(|server| server.contents.as_ref()) {
            Some(Ok(Contents::Databases(names))) => names.as_slice(),
            _ => &[],
        };
        databases.iter().flat_map(|name| {
            let folder = self.folders.get(&Place::Database(name.clone()));
            let tables = match folder.and_then(|folder| folder.contents.as_ref()) {
                Some(Ok(Contents::Tables(tables))) => tables.as_slice(),
                _ => &[],
            };
            tables.iter().map(|table| (name.as_str(), table))
        })
    }

    pub fn table(&self, place: &Place, index: usize) -> Option<&CountedTable> {
        match self.folders.get(place)?.contents.as_ref()? {
            Ok(Contents::Tables(tables)) => tables.get(index),
            _ => None,
        }
    }

    /// Shows a place and loads it if needed. After a failure this tries again.
    pub fn expand(&mut self, place: &Place, cx: &mut Context<Self>) {
        let folder = self.folders.entry(place.clone()).or_default();
        folder.expanded = true;
        let needs_list = folder.request.is_none() && !matches!(folder.contents, Some(Ok(_)));
        match self.link {
            Link::Closed(_) => self.connect(cx),
            Link::Open if needs_list => self.load(place, cx),
            _ => {}
        }
        cx.notify();
    }

    pub fn collapse(&mut self, place: &Place, cx: &mut Context<Self>) {
        if let Some(folder) = self.folders.get_mut(place) {
            folder.expanded = false;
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
        let mut places = vec![place.clone()];
        if *place == Place::Server {
            let databases = self.folders.keys().filter(|folder| *folder != place);
            places.extend(databases.cloned());
        }
        for place in places {
            if self.is_expanded(&Place::Server) && self.is_expanded(&place) {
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
        if let Some(folder) = self.folders.get_mut(place)
            && folder.request.take().is_some()
            && folder.contents.is_none()
        {
            folder.expanded = false;
        }
        self.count_next(cx);
        cx.notify();
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        self.close();
        self.link = Link::Connecting;
        self.folders.entry(Place::Server).or_default().expanded = true;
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
        for folder in self.folders.values_mut() {
            folder.request = None;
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
            .folders
            .iter()
            .find(|(_, folder)| {
                matches!(&folder.request, Some(Pending::Sent(request)) if answers(request))
            })
            .map(|(place, _)| place.clone())
        {
            self.show_list(&place, result);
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
            .folders
            .iter()
            .filter(|(place, folder)| {
                place.database() == Some(database)
                    && matches!(folder.request, Some(Pending::Waiting))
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
        for (place, folder) in &mut self.folders {
            if place.database() == Some(database) && folder.request.take().is_some() {
                folder.contents = Some(Err(problem.clone()));
            }
        }
        let below = |place: &Place| place.database() == Some(database);
        let counting = self.counting.take_if(|(place, _)| below(place));
        let uncounted = self.uncounted.iter().filter(|place| below(place)).cloned();
        let without_counts: Vec<_> = uncounted.chain(counting.map(|(place, _)| place)).collect();
        for place in without_counts {
            if let Some(folder) = self.folders.get_mut(&place) {
                folder.warning = Some(no_counts(problem.message.clone()));
            }
        }
        self.uncounted.retain(|place| !below(place));
        self.count_next(cx);
        cx.notify();
    }

    /// Closes connections to other databases that have nothing to do: at once
    /// if they are not open yet, as after a cancellation, or else in a while.
    fn close_idle(&mut self, cx: &mut Context<Self>) {
        let (folders, uncounted, counting) = (&self.folders, &self.uncounted, &self.counting);
        self.others.retain(|database, link| {
            let below = |place: &Place| place.database() == Some(database);
            let is_busy = uncounted.iter().any(below)
                || counting.as_ref().is_some_and(|(place, _)| below(place))
                || folders
                    .iter()
                    .any(|(place, folder)| below(place) && folder.request.is_some());
            if is_busy {
                link.closing = None;
            } else if link.connected && link.closing.is_none() {
                let database = database.clone();
                link.closing = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(IDLE).await;
                    let _ = this.update(cx, |this, _| this.others.remove(&database));
                }));
            }
            is_busy || link.connected
        });
    }

    fn show_list(&mut self, place: &Place, result: Result<Answer, DriverError>) {
        let contents = match result {
            Ok(Answer::Databases(names)) => Ok(Contents::Databases(names)),
            Ok(Answer::Tables(tables)) => {
                let label = |table: Table| CountedTable {
                    label: table
                        .label(self.capabilities.and_then(|can| can.default_schema))
                        .into(),
                    table,
                    rows: None,
                };
                let mut tables: Vec<_> = tables.into_iter().map(label).collect();
                tables
                    .sort_by_cached_key(|table| (table.label.to_lowercase(), table.label.clone()));
                Ok(Contents::Tables(tables))
            }
            Ok(_) => Err(Problem::unexpected_answer()),
            Err(error) => Err(Problem::from(&error)),
        };
        if let Ok(Contents::Databases(names)) = &contents {
            let databases = self.folders.keys();
            let gone = databases.filter(|folder| {
                let name = folder.database();
                name.is_some_and(|name| !names.iter().any(|listed| listed == name))
            });
            for database in gone.cloned().collect::<Vec<_>>() {
                self.forget(&database);
            }
        }
        let has_tables = matches!(&contents, Ok(Contents::Tables(tables)) if !tables.is_empty());
        if has_tables
            && self
                .capabilities
                .is_some_and(|can| can.estimated_row_counts)
        {
            self.uncounted.push_back(place.clone());
        }
        if let Some(folder) = self.folders.get_mut(place) {
            folder.request = None;
            folder.contents = Some(contents);
        }
    }

    fn show_counts(&mut self, place: &Place, result: Result<Answer, DriverError>) {
        let Some(folder) = self.folders.get_mut(place) else {
            return;
        };
        let counts = match result {
            Ok(Answer::RowCounts(counts)) => counts,
            Ok(_) => {
                folder.warning = Some(Problem::unexpected_answer());
                return;
            }
            Err(error) => {
                folder.warning = Some(no_counts(error.message.into()));
                return;
            }
        };
        let counts: HashMap<Table, RowCount> = counts
            .into_iter()
            .map(|TableRowCount { table, rows }| (table, rows))
            .collect();
        if let Some(Ok(Contents::Tables(tables))) = &mut folder.contents {
            for counted in tables {
                counted.rows = counts.get(&counted.table).copied();
            }
        }
    }

    /// Asks for the list of a place, ahead of any row counts.
    fn load(&mut self, place: &Place, cx: &mut Context<Self>) {
        let folder = self.folders.entry(place.clone()).or_default();
        folder.contents.take_if(|contents| contents.is_err());
        folder.warning = None;
        folder.request = None;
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
        if let Some(folder) = self.folders.get_mut(place) {
            folder.request = request;
        }
        self.close_idle(cx);
    }

    fn request(&mut self, place: &Place, cx: &mut Context<Self>) -> Option<Pending> {
        let Some(session) = self.session_for(place) else {
            let database = self.other_database(place)?;
            self.connect_to(database, cx);
            return Some(Pending::Waiting);
        };
        Some(Pending::Sent(match place {
            Place::Server => session.list_databases(),
            Place::Database(database) => session.list_tables(database),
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
                    Ok(names) => this.show_list(&Place::Server, Ok(Answer::Databases(names))),
                    Err(Problem { message, .. }) => {
                        let request = this.request(&Place::Server, cx);
                        if let Some(folder) = this.folders.get_mut(&Place::Server) {
                            folder.request = request;
                            folder.warning = Some(Problem {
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

    fn count_next(&mut self, cx: &mut Context<Self>) {
        let listing = self.folders.values().any(|folder| folder.request.is_some());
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
        self.folders.remove(place);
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
