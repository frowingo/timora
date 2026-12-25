//! What an open connection contains, loaded level by level.

use std::collections::{HashMap, VecDeque};

use gpui_kit::{Context, Entity, SharedString, Task};
use timora_core::{
    Answer, Capabilities, DriverError, Event, EventKind, RequestHandle, RowCount, Scope, Session,
    Table, TableRowCount,
};

use crate::connections::{Connections, Problem, SavedConnection};

/// Something that can be expanded.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    Server,
    Database(String),
    Schema { database: String, schema: String },
}

impl Place {
    /// The part of the name its parent does not have.
    pub fn name(&self) -> &str {
        match self {
            Self::Server => "",
            Self::Database(name) | Self::Schema { schema: name, .. } => name,
        }
    }

    pub fn parent(&self) -> Option<Self> {
        match self {
            Self::Server => None,
            Self::Database(_) => Some(Self::Server),
            Self::Schema { database, .. } => Some(Self::Database(database.clone())),
        }
    }

    fn depth(&self) -> usize {
        match self {
            Self::Server => 0,
            Self::Database(_) => 1,
            Self::Schema { .. } => 2,
        }
    }

    /// Whether this is `other` or somewhere below it.
    fn is_in(&self, other: &Self) -> bool {
        self == other || self.parent().is_some_and(|parent| parent.is_in(other))
    }

    /// Where its tables are, or `None` for a server.
    fn scope(&self) -> Option<Scope> {
        match self {
            Self::Server => None,
            Self::Database(database) => Some(Scope {
                database: database.clone(),
                schema: None,
            }),
            Self::Schema { database, schema } => Some(Scope {
                database: database.clone(),
                schema: Some(schema.clone()),
            }),
        }
    }
}

pub enum Contents {
    Places(Vec<Place>),
    Tables(Vec<CountedTable>),
}

pub struct CountedTable {
    pub table: Table,
    /// `None` until the server has answered, or if it has no estimate.
    pub rows: Option<RowCount>,
}

/// A place that has been expanded.
#[derive(Default)]
struct Folder {
    expanded: bool,
    /// The list being loaded. Dropping it cancels the request.
    request: Option<RequestHandle>,
    /// Stays while the list is loaded again.
    contents: Option<Result<Contents, Problem>>,
    /// Why the tables have no row counts.
    counts_problem: Option<Problem>,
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
    capabilities: Capabilities,
    link: Link,
    folders: HashMap<Place, Folder>,
    /// Places whose tables still need row counts.
    uncounted: VecDeque<Place>,
    counting: Option<(Place, RequestHandle)>,
    connecting: Option<RequestHandle>,
    session: Option<Session>,
    events: Task<()>,
}

impl Catalog {
    /// Starts connecting.
    pub fn open(
        connection: SavedConnection,
        connections: Entity<Connections>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut catalog = Self {
            connection,
            capabilities: connections.read(cx).capabilities(),
            connections,
            link: Link::Connecting,
            folders: HashMap::new(),
            uncounted: VecDeque::new(),
            counting: None,
            connecting: None,
            session: None,
            events: Task::ready(()),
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

    /// What the user should know about a place, including missing row counts.
    pub fn problem(&self, place: &Place) -> Option<&Problem> {
        match self.view(place) {
            View::Failed(problem) => Some(problem),
            _ => self.counts_problem(place),
        }
    }

    pub fn counts_problem(&self, place: &Place) -> Option<&Problem> {
        self.folders.get(place)?.counts_problem.as_ref()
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
            Link::Open if needs_list => self.load(place),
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
        let mut below: Vec<_> = self
            .folders
            .keys()
            .filter(|folder| folder.is_in(place))
            .cloned()
            .collect();
        // Parents first, so that a child that is gone is dropped before the
        // server is asked about it.
        below.sort_by_key(Place::depth);
        for folder in below {
            if self.is_visible(&folder) {
                self.load(&folder);
            } else {
                self.forget(&folder);
            }
        }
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
        self.count_next();
        cx.notify();
    }

    /// Whether every place above is expanded, and this one too.
    fn is_visible(&self, place: &Place) -> bool {
        self.is_expanded(place) && place.parent().is_none_or(|parent| self.is_visible(&parent))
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
        self.counting = None;
        self.uncounted.clear();
        for folder in self.folders.values_mut() {
            folder.request = None;
        }
    }

    fn receive(&mut self, event: Event, cx: &mut Context<Self>) {
        let EventKind::Finished(result) = event.kind else {
            return;
        };
        let answers = |request: &RequestHandle| request.id() == event.request;

        if self
            .connecting
            .take_if(|request| answers(request))
            .is_some()
        {
            match result {
                Ok(_) => {
                    self.link = Link::Open;
                    self.refresh(&Place::Server, cx);
                }
                Err(error) => self.fail(Problem::from(&error), cx),
            }
            return;
        }
        if let Some((place, _)) = self.counting.take_if(|(_, request)| answers(request)) {
            self.show_counts(&place, result);
        } else if let Some(place) = self
            .folders
            .iter()
            .find(|(_, folder)| folder.request.as_ref().is_some_and(answers))
            .map(|(place, _)| place.clone())
        {
            self.show_list(&place, result);
        }
        self.count_next();
        cx.notify();
    }

    fn show_list(&mut self, place: &Place, result: Result<Answer, DriverError>) {
        let contents = match result {
            Ok(Answer::Databases(names)) => Ok(Contents::Places(
                names.into_iter().map(Place::Database).collect(),
            )),
            Ok(Answer::Schemas(names)) => Ok(Contents::Places(
                names
                    .into_iter()
                    .map(|schema| Place::Schema {
                        database: place.name().to_owned(),
                        schema,
                    })
                    .collect(),
            )),
            Ok(Answer::Tables(tables)) => Ok(Contents::Tables(
                tables
                    .into_iter()
                    .map(|table| CountedTable { table, rows: None })
                    .collect(),
            )),
            Ok(_) => Err(Problem::unexpected_answer()),
            Err(error) => Err(Problem::from(&error)),
        };
        if let Ok(Contents::Places(children)) = &contents {
            let gone: Vec<_> = self
                .folders
                .keys()
                .filter(|folder| folder.parent().as_ref() == Some(place))
                .filter(|folder| !children.contains(folder))
                .cloned()
                .collect();
            for folder in gone {
                self.forget(&folder);
            }
        }
        let has_tables = matches!(&contents, Ok(Contents::Tables(tables)) if !tables.is_empty());
        if has_tables && self.capabilities.estimated_row_counts {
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
                folder.counts_problem = Some(Problem::unexpected_answer());
                return;
            }
            Err(error) => {
                folder.counts_problem = Some(Problem {
                    title: "Row counts are not available",
                    message: SharedString::from(error.message),
                });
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
    fn load(&mut self, place: &Place) {
        let Some(session) = &self.session else {
            return;
        };
        let request = match place {
            Place::Server => session.list_databases(),
            Place::Database(database) if self.capabilities.schemas => {
                session.list_schemas(database)
            }
            Place::Database(_) | Place::Schema { .. } => match place.scope() {
                Some(scope) => session.list_tables(scope),
                None => return,
            },
        };
        self.uncounted.retain(|uncounted| uncounted != place);
        if let Some((counting, _)) = self.counting.take()
            && counting != *place
        {
            self.uncounted.push_front(counting);
        }
        let folder = self.folders.entry(place.clone()).or_default();
        folder.request = Some(request);
        folder.contents.take_if(|contents| contents.is_err());
        folder.counts_problem = None;
    }

    fn count_next(&mut self) {
        let listing = self.folders.values().any(|folder| folder.request.is_some());
        if listing || self.counting.is_some() {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        if let Some(place) = self.uncounted.pop_front()
            && let Some(scope) = place.scope()
        {
            self.counting = Some((place, session.estimate_row_counts(scope)));
        }
    }

    /// Drops a place and everything below it, with their requests.
    fn forget(&mut self, place: &Place) {
        self.folders.retain(|folder, _| !folder.is_in(place));
        self.uncounted.retain(|uncounted| !uncounted.is_in(place));
        self.counting.take_if(|(counting, _)| counting.is_in(place));
    }
}
