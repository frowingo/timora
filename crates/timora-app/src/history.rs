//! The queries that ran before, in the sidebar. A click opens one again.

use std::{
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Task, TestSupportExt as _, Window,
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, StyledExt as _,
        WindowExt as _,
        alert::Alert,
        button::{Button, ButtonVariant, ButtonVariants as _},
        h_flex,
        list::{List, ListDelegate, ListEvent, ListItem, ListState},
        v_flex,
    },
    div,
};
use serde::{Deserialize, Serialize};
use timora_core::DatabaseKind;
use uuid::Uuid;

use crate::{
    connections::{ConnectionId, SavedConnection},
    disk::Stored,
};

/// The most queries that are kept.
const LIMIT: usize = 500;
/// The most text of all of them, in bytes. The file is written after every run.
const TEXT_LIMIT: usize = 4 * 1024 * 1024;
/// A row has room for less.
const SHOWN: usize = 200;

/// A query and where it ran.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PastQuery {
    id: Uuid,
    pub text: String,
    pub connection: ConnectionId,
    /// As it was called then. It may be deleted by now.
    connection_name: String,
    pub kind: DatabaseKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    /// The container, for a database whose queries do not name it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
    /// Seconds since 1970.
    at: u64,
}

impl PastQuery {
    pub fn new(
        text: String,
        connection: &SavedConnection,
        database: Option<String>,
        table: Option<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            text,
            connection: connection.id,
            connection_name: connection.name.clone(),
            kind: connection.kind,
            database,
            table,
            at: now(),
        }
    }

    fn is_same(&self, other: &Self) -> bool {
        self.connection == other.connection
            && self.database == other.database
            && self.table == other.table
            && self.text == other.text
    }

    /// Its start on one line.
    fn title(&self) -> SharedString {
        let mut title = String::new();
        for word in self.text.split_whitespace() {
            if !title.is_empty() {
                title.push(' ');
            }
            // A word can be megabytes long.
            title.extend(word.chars().take(SHOWN));
            if title.len() > SHOWN {
                break;
            }
        }
        title.into()
    }

    fn place(&self) -> String {
        match (&self.database, &self.table) {
            (Some(database), Some(table)) => {
                format!("{database}.{table}, {}", self.connection_name)
            }
            (Some(database), None) => format!("{database}, {}", self.connection_name),
            (None, _) => self.connection_name.clone(),
        }
    }
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap_or(Duration::ZERO).as_secs()
}

/// `5 min ago`. It needs no time zone.
fn ago(seconds: u64) -> String {
    let (number, unit) = match seconds {
        0..60 => return "just now".into(),
        60..3_600 => (seconds / 60, "min"),
        3_600..86_400 => (seconds / 3_600, "h"),
        86_400..172_800 => (1, "day"),
        _ => (seconds / 86_400, "days"),
    };
    format!("{number} {unit} ago")
}

/// The newest is the first.
#[derive(Default, Serialize, Deserialize)]
struct Queries {
    queries: Vec<PastQuery>,
}

impl Queries {
    /// A query that ran before in the same place moves to the top.
    fn add(&mut self, query: PastQuery) {
        self.queries.retain(|other| !other.is_same(&query));
        self.queries.insert(0, query);
        let mut length = 0;
        let fits = |query: &&PastQuery| {
            length += query.text.len();
            length <= TEXT_LIMIT
        };
        let fitting = self.queries.iter().take(LIMIT).take_while(fits).count();
        self.queries.truncate(fitting);
    }
}

/// The user wants to have a query in a tab again.
pub struct Reopen(pub PastQuery);

pub struct HistoryPanel {
    stored: Entity<Stored<Queries>>,
    list: Entity<ListState<Rows>>,
    _changes: [Subscription; 2],
}

impl EventEmitter<Reopen> for HistoryPanel {}

/// The rows that contain the text of the search.
struct Rows {
    stored: Entity<Stored<Queries>>,
    search: String,
    shown: Vec<PastQuery>,
    selected: Option<IndexPath>,
}

impl Rows {
    fn update(&mut self, cx: &App) {
        let words: Vec<_> = self.search.split_whitespace().collect();
        let queries = self.stored.read(cx).value().queries.iter();
        let found = queries.filter(|query| {
            if words.is_empty() {
                return true;
            }
            let text = format!("{} {}", query.text, query.place()).to_lowercase();
            words.iter().all(|word| text.contains(word))
        });
        self.shown = found.cloned().collect();
    }
}

impl ListDelegate for Rows {
    type Item = ListItem;

    fn perform_search(
        &mut self,
        query: &str,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        self.search = query.to_lowercase();
        self.update(cx);
        Task::ready(())
    }

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.shown.len()
    }

    fn render_item(
        &mut self,
        index: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        let query = self.shown.get(index.row)?;
        let (id, stored) = (query.id, self.stored.clone());
        let group = SharedString::from(format!("past-query-{id}"));
        let about = format!(
            "{} · {}",
            ago(now().saturating_sub(query.at)),
            query.place()
        );
        let remove = Button::new("remove-query")
            .ghost()
            .xsmall()
            .icon(IconName::Close)
            .accessibility_label("Remove from History")
            .tooltip("Remove from History")
            .on_click(move |_, _, cx| {
                // The row would take the click too.
                cx.stop_propagation();
                stored.update(cx, |stored, cx| {
                    stored.change(move |all| all.queries.retain(|query| query.id != id), cx);
                });
            });
        let texts = v_flex()
            .flex_1()
            .min_w_0()
            .child(div().truncate().child(query.title()))
            .child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(about),
            );
        let line = h_flex()
            .group(group.clone())
            .w_full()
            .gap_1()
            .child(texts)
            .child(
                div()
                    .invisible()
                    .group_hover(group, |style| style.visible())
                    .child(remove),
            );
        Some(
            ListItem::new(SharedString::from(id.to_string()))
                .mx_1p5()
                .rounded(cx.theme().radius)
                .px_2()
                .py_1()
                .text_sm()
                .child(line),
        )
    }

    fn item_accessibility_label(&self, index: IndexPath, _: &App) -> Option<SharedString> {
        let query = self.shown.get(index.row)?;
        Some(format!("{}, {}", query.title(), query.place()).into())
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        let text = match self.search.trim().is_empty() {
            true => "Queries you run will appear here.",
            false => "No query contains this text.",
        };
        div()
            .p_3()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(text)
    }

    fn set_selected_index(
        &mut self,
        index: Option<IndexPath>,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        self.selected = index;
        cx.notify();
    }
}

impl HistoryPanel {
    pub fn new(path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let stored = cx.new(|cx| Stored::new(path, cx));
        let rows = Rows {
            stored: stored.clone(),
            search: String::new(),
            shown: Vec::new(),
            selected: None,
        };
        let list = cx.new(|cx| ListState::new(rows, window, cx).searchable(true));
        Self {
            _changes: [
                cx.observe(&stored, |this, _, cx| {
                    this.list.update(cx, |list, cx| {
                        list.delegate_mut().update(cx);
                        cx.notify();
                    });
                    cx.notify();
                }),
                cx.subscribe(&list, |this, _, event: &ListEvent, cx| {
                    if let ListEvent::Confirm(index) = event {
                        let shown = &this.list.read(cx).delegate().shown;
                        if let Some(query) = shown.get(index.row).cloned() {
                            cx.emit(Reopen(query));
                        }
                    }
                }),
            ],
            stored,
            list,
        }
    }

    pub fn add(&self, query: PastQuery, cx: &mut Context<Self>) {
        self.stored.update(cx, |stored, cx| {
            stored.change(move |all| all.add(query.clone()), cx);
        });
    }

    fn ask_to_clear(&self, window: &mut Window, cx: &mut Context<Self>) {
        let stored = self.stored.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let stored = stored.clone();
            alert
                .title("Clear the history?")
                .description("This removes all queries from the list. Open tabs stay as they are.")
                .show_cancel(true)
                .ok_text("Clear")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    stored.update(cx, |stored, cx| {
                        stored.change(|all| all.queries.clear(), cx);
                    });
                    true
                })
        });
    }
}

impl Focusable for HistoryPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.list.focus_handle(cx)
    }
}

impl Render for HistoryPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stored = self.stored.read(cx);
        let is_empty = stored.value().queries.is_empty();
        let problem = stored.problem().cloned();
        v_flex()
            .id("history")
            .test_support()
            .size_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .child(
                h_flex()
                    .h_10()
                    .pl_3()
                    .pr_2()
                    .flex_shrink_0()
                    .text_sm()
                    .child(div().flex_1().font_semibold().child("History"))
                    .child(
                        Button::new("clear-history")
                            .ghost()
                            .small()
                            .label("Clear…")
                            .accessibility_label("Clear History…")
                            .disabled(is_empty)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.ask_to_clear(window, cx);
                            })),
                    ),
            )
            .children(problem.map(|why| {
                div()
                    .px_2()
                    .pb_2()
                    .child(Alert::error("history-problem", why).title("History not kept"))
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(List::new(&self.list).search_placeholder("Search history")),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(text: &str, database: &str) -> PastQuery {
        PastQuery {
            id: Uuid::new_v4(),
            text: text.into(),
            connection: serde_json::from_str("\"00000000-0000-0000-0000-000000000001\"").unwrap(),
            connection_name: "Local".into(),
            kind: DatabaseKind::SqlServer,
            database: Some(database.into()),
            table: None,
            at: 0,
        }
    }

    fn texts(all: &Queries) -> Vec<&str> {
        let texts = all.queries.iter().map(|query| query.text.as_str());
        texts.collect()
    }

    #[test]
    fn the_same_query_on_another_container_is_another_one() {
        let on = |table: &str| PastQuery {
            table: Some(table.into()),
            ..query("SELECT * FROM c", "shop")
        };
        assert!(on("orders").is_same(&on("orders")));
        assert!(!on("orders").is_same(&on("customers")));
        assert_eq!(on("orders").place(), "shop.orders, Local");
        let kept = serde_json::to_string(&on("orders")).unwrap();
        let read: PastQuery = serde_json::from_str(&kept).unwrap();
        assert_eq!(read.table.as_deref(), Some("orders"));
        // Files of earlier versions have none.
        let kept = serde_json::to_string(&query("SELECT 1", "shop")).unwrap();
        assert!(!kept.contains("table"));
    }

    #[test]
    fn holds_each_query_once_and_the_newest_first() {
        let mut all = Queries::default();
        for text in ["one", "two", "one"] {
            all.add(query(text, "shop"));
        }
        assert_eq!(texts(&all), ["one", "two"]);
        all.add(query("one", "other"));
        assert_eq!(texts(&all), ["one", "one", "two"]);
    }

    #[test]
    fn forgets_the_oldest() {
        let mut all = Queries::default();
        for number in 0..LIMIT + 5 {
            all.add(query(&number.to_string(), "shop"));
        }
        assert_eq!(all.queries.len(), LIMIT);
        assert_eq!(all.queries[0].text, (LIMIT + 4).to_string());
        all.add(query(&"x".repeat(TEXT_LIMIT - 3), "shop"));
        assert_eq!(all.queries.len(), 2);
    }

    #[test]
    fn describes_a_query_briefly() {
        assert_eq!(query(" SELECT\n\t1 ", "shop").title(), "SELECT 1");
        let long = query(&"ş".repeat(1_000_000), "shop");
        assert_eq!(long.title().chars().count(), SHOWN);
        assert_eq!(long.place(), "shop, Local");
        let times = [5, 60, 7_300, 90_000, 200_000].map(ago);
        let expected = [
            "just now",
            "1 min ago",
            "2 h ago",
            "1 day ago",
            "2 days ago",
        ];
        assert_eq!(times, expected);
    }
}
