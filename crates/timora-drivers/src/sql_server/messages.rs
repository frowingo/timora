//! Collects what the server says besides its results, such as `PRINT` output.
//!
//! `tiberius` 0.13 reads these messages but does not return them. It only
//! reports them as `tracing` events, so this listens to the places in its source
//! that do so. See `docs/decisions/0003-sql-server-messages.md`.

use std::{
    fmt,
    sync::{Arc, LazyLock, Mutex, PoisonError},
};

use timora_core::{MessageKind, RowCount, ServerMessage};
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

/// Where our patch reports the rows a statement affected.
const ROWS_TARGET: &str = "tiberius::tds::codec::token::token_done";

/// Keeps `tracing` from switching our events off.
///
/// It decides once for each event whether anyone listens. With fewer than two
/// listeners alive it asks only the thread that reports the event first. If that
/// one reads a response nobody listens to, such as a login, the messages of a query
/// on another thread are lost. With two it asks all listeners.
static ALWAYS_LISTENING: LazyLock<[Dispatch; 2]> =
    LazyLock::new(|| [(); 2].map(|()| Dispatch::new(Listener(Arc::default()))));

/// Must be called before `tiberius` is used.
pub(super) fn keep_listening() {
    LazyLock::force(&ALWAYS_LISTENING);
}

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
        match metadata.target() {
            TARGET => kind(metadata).is_some() || is_change(metadata),
            ROWS_TARGET => *metadata.level() == Level::DEBUG,
            _ => false,
        }
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(LevelFilter::DEBUG)
    }

    fn event(&self, event: &Event<'_>) {
        let mut fields = Fields::default();
        event.record(&mut fields);

        let mut state = self.0.lock();
        let message = if event.metadata().target() == ROWS_TARGET {
            let Some(text) = rows_changed(fields.command, fields.rows) else {
                return;
            };
            ServerMessage::info(text)
        } else if let Some(kind) = kind(event.metadata()) {
            // tiberius returns the first error as the result of the query.
            if kind == MessageKind::Error && !std::mem::replace(&mut state.failed, true) {
                return;
            }
            ServerMessage {
                kind,
                code: u32::try_from(fields.code).ok().filter(|code| *code > 0),
                ..ServerMessage::info(fields.message)
            }
        } else {
            if let Some(new) = new_database(&fields.message, state.database.as_deref()) {
                state.database = Some(new.to_owned());
            }
            return;
        };
        state.waiting.push(message);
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

/// Says what a statement did, by its number in the protocol. A `SELECT` has a
/// number too, but its rows are counted where they are shown.
fn rows_changed(command: u64, rows: u64) -> Option<String> {
    let verb = match command {
        195 => "inserted",
        196 => "deleted",
        197 => "updated",
        // MERGE
        279 => "changed",
        _ => return None,
    };
    let unit = if rows == 1 { "row" } else { "rows" };
    Some(format!("{} {unit} {verb}", RowCount::Exact(rows)))
}

#[derive(Default)]
struct Fields {
    message: String,
    code: u64,
    command: u64,
    rows: u64,
}

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        match field.name() {
            "code" => self.code = value,
            "command" => self.command = value,
            "rows" => self.rows = value,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert_one_row() {
        tracing::event!(target: ROWS_TARGET, Level::DEBUG, command = 195_u64, rows = 1_u64);
    }

    /// Such as the explorer, which reads a response while a query runs.
    #[test]
    fn work_without_a_listener_does_not_silence_a_query() {
        keep_listening();
        let messages = Messages::new(None);
        let subscriber = messages.subscriber();
        insert_one_row();
        tracing::dispatcher::with_default(&subscriber, insert_one_row);
        assert_eq!(messages.take(), [ServerMessage::info("1 row inserted")]);
    }
}
