//! Collects what the server says besides its results, such as `PRINT` output.
//!
//! `tiberius` 0.13 reads these messages but does not return them. It only
//! reports them as `tracing` events, so this listens to the two places in its
//! source that do so. See `docs/decisions/0003-sql-server-messages.md`.

use std::{
    fmt,
    sync::{Arc, Mutex, PoisonError},
};

use timora_core::{MessageKind, ServerMessage};
use tokio::sync::Notify;
use tracing::{
    Dispatch, Event, Level, Metadata, Subscriber,
    field::{Field, Visit},
    level_filters::LevelFilter,
    span,
};

const TARGET: &str = "tiberius::tds::stream::token";

/// The line in our copy of tiberius that reports an informational message. Another
/// line uses the same level for changes such as `USE`, so only the line tells
/// them apart. The integration tests fail if an upgrade or a patch moves it.
const INFO_LINE: u32 = 404;

/// The line that reports changes of the session, such as another database.
const CHANGE_LINE: u32 = 397;

/// The messages of one request.
#[derive(Default)]
pub(super) struct Messages {
    shared: Arc<Shared>,
    subscriber: std::sync::OnceLock<Dispatch>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    arrived: Notify,
}

#[derive(Default)]
struct State {
    waiting: Vec<ServerMessage>,
    failed: bool,
    database: Option<String>,
}

impl Messages {
    /// `database` is the one the request starts in.
    pub(super) fn new(database: Option<String>) -> Self {
        let messages = Self::default();
        messages.shared.lock().database = database;
        messages
    }

    /// Must be active whenever `tiberius` reads a response.
    pub(super) fn subscriber(&self) -> Dispatch {
        self.subscriber
            .get_or_init(|| Dispatch::new(Listener(Arc::clone(&self.shared))))
            .clone()
    }

    /// Waits for the next message.
    pub(super) async fn arrived(&self) {
        self.shared.arrived.notified().await;
    }

    pub(super) fn take(&self) -> Vec<ServerMessage> {
        std::mem::take(&mut self.shared.lock().waiting)
    }

    /// The database the request has changed to, or else the one it started in.
    pub(super) fn database(&self) -> Option<String> {
        self.shared.lock().database.clone()
    }
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Listener(Arc<Shared>);

impl Subscriber for Listener {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.target() == TARGET && (kind(metadata).is_some() || is_change(metadata))
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(LevelFilter::DEBUG)
    }

    fn event(&self, event: &Event<'_>) {
        let mut text = Text::default();
        event.record(&mut text);

        let mut state = self.0.lock();
        let Some(kind) = kind(event.metadata()) else {
            if let Some(new) = new_database(&text.0, state.database.as_deref()) {
                state.database = Some(new.to_owned());
            }
            return;
        };
        // tiberius returns the first error as the result of the query.
        if kind == MessageKind::Error && !std::mem::replace(&mut state.failed, true) {
            return;
        }
        state.waiting.push(ServerMessage { kind, text: text.0 });
        self.0.arrived.notify_one();
    }

    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }

    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}

    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

    fn enter(&self, _: &span::Id) {}

    fn exit(&self, _: &span::Id) {}
}

fn kind(metadata: &Metadata<'_>) -> Option<MessageKind> {
    match *metadata.level() {
        Level::ERROR => Some(MessageKind::Error),
        Level::DEBUG if metadata.line() == Some(INFO_LINE) => Some(MessageKind::Info),
        _ => None,
    }
}

fn is_change(metadata: &Metadata<'_>) -> bool {
    *metadata.level() == Level::DEBUG && metadata.line() == Some(CHANGE_LINE)
}

/// Reads `Database change from 'old' to 'new'`. Knowing the old name keeps a new
/// one that contains quotes whole.
fn new_database<'a>(change: &'a str, old: Option<&str>) -> Option<&'a str> {
    let names = change.strip_prefix("Database change from '")?;
    let new = old
        .and_then(|old| names.strip_prefix(old)?.strip_prefix("' to '"))
        .or_else(|| Some(names.rsplit_once("' to '")?.1))?;
    new.strip_suffix('\'')
}

#[derive(Default)]
struct Text(String);

impl Visit for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}
