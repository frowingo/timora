//! One table: how it is built, or rows that can be changed.

mod design;
mod rows;

use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, Window,
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
        alert::Alert,
        button::{Button, ButtonVariants as _},
        dialog::DialogFooter,
        h_flex,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu as _, PopupMenuItem},
        spinner::Spinner,
        table::{DataTable, TableState},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, rems,
};
use timora_core::{
    Answer, Comparison, DriverError, EditableRows, Event, EventKind, Filter, RequestHandle,
    RowChange, RowChanges, RowCount, RowsRequest, Saved, Session, Table,
};
use tokio::sync::oneshot;

use super::{
    CopyResult, Place, RunQuery,
    result::Items,
    row_range,
    tab::{Origin, picker, scrolling},
};
use crate::connections::{Connections, Problem, SavedConnection};
use design::DesignTable;
use rows::{EditCell, EditTable};

pub use rows::init;

/// How many rows the user can choose to see.
const LIMITS: [usize; 3] = [200, 400, 1000];

/// What a tab shows of its table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aspect {
    Design,
    Rows,
}

/// Which table, and where it is.
#[derive(Clone)]
pub struct Shown {
    pub connection: SavedConnection,
    pub database: String,
    pub table: Table,
    /// The name to show.
    pub name: SharedString,
    pub aspect: Aspect,
}

pub struct TableTab {
    number: usize,
    shown: Shown,
    connections: Entity<Connections>,
    /// Open from the first request until the tab closes, or the server ends it.
    link: Option<Link>,
    work: Option<Work>,
    content: Content,
    note: Option<SharedString>,
    problem: Option<Problem>,
    limit: usize,
    filter: FilterChoice,
    value: Entity<InputState>,
    focus: FocusHandle,
    /// The filter of the rows on the screen.
    applied: Option<Filter>,
    /// Told when the changes are saved, or that they are not.
    waiting: Vec<oneshot::Sender<bool>>,
    /// New rows were saved, which may not be among those that are read next.
    added: bool,
    _typing: Subscription,
    /// The bar shows whether there are changes.
    _editing: Option<Subscription>,
    _selecting: Option<Subscription>,
}

#[derive(Default)]
struct FilterChoice {
    column: Option<String>,
    comparison: Comparison,
}

enum Content {
    /// Until the first answer.
    Nothing,
    Design(Entity<TableState<DesignTable>>),
    Rows(Entity<TableState<EditTable>>),
}

/// The session, or the attempt to open one. Dropping it closes the connection and
/// drops every late answer.
struct Link {
    session: Option<Session>,
    connecting: Option<RequestHandle>,
    connected: bool,
    _events: Task<()>,
}

/// What the tab waits for. It is sent when there is a connection.
struct Work {
    task: Job,
    request: Option<RequestHandle>,
}

#[derive(Clone)]
enum Job {
    /// With changes that were not saved and are put back.
    Load(Vec<RowChange>),
    Save(Vec<RowChange>),
    Delete {
        rows: Vec<RowChange>,
        /// Changes to other rows that were not saved and are put back.
        unsaved: Vec<RowChange>,
    },
}

impl TableTab {
    /// Starts loading at once.
    pub fn new(
        number: usize,
        shown: Shown,
        connections: Entity<Connections>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let value = cx.new(|cx| InputState::new(window, cx).placeholder("Value"));
        let typing = cx.subscribe_in(&value, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.apply(window, cx);
            }
        });
        let mut tab = Self {
            number,
            shown,
            connections,
            link: None,
            work: None,
            content: Content::Nothing,
            note: None,
            problem: None,
            limit: LIMITS[0],
            filter: FilterChoice::default(),
            value,
            focus: cx.focus_handle(),
            applied: None,
            waiting: Vec::new(),
            added: false,
            _typing: typing,
            _editing: None,
            _selecting: None,
        };
        tab.start(Job::Load(Vec::new()), window, cx);
        tab
    }

    pub fn number(&self) -> usize {
        self.number
    }

    pub fn title(&self) -> SharedString {
        let what = match self.shown.aspect {
            Aspect::Design => "Design",
            Aspect::Rows => "Edit Data",
        };
        format!("{} · {what}", self.shown.name).into()
    }

    pub fn shows(&self, other: &Shown) -> bool {
        let Shown {
            connection,
            database,
            table,
            aspect,
            ..
        } = &self.shown;
        connection.id == other.connection.id
            && connection.leads_to_same_place(&other.connection)
            && *database == other.database
            && *table == other.table
            && *aspect == other.aspect
    }

    /// What a new query takes over.
    pub fn origin(&self) -> Origin {
        let database = SharedString::from(&self.shown.database);
        Origin::of(self.shown.connection.clone(), database)
    }

    pub fn is_running(&self) -> bool {
        self.work.is_some()
    }

    fn is_saving(&self) -> bool {
        matches!(&self.work, Some(work) if matches!(work.task, Job::Save(_)))
    }

    pub fn connected(&self) -> Option<&SavedConnection> {
        let open = self.link.as_ref().is_some_and(|link| link.connected);
        open.then_some(&self.shown.connection)
    }

    pub fn place(&self) -> Place {
        Place {
            connection: SharedString::from(&self.shown.connection.name),
            database: Some(SharedString::from(&self.shown.database)),
            connected: self.connected().is_some(),
        }
    }

    pub fn has_unsaved_rows(&self, cx: &App) -> bool {
        self.changed_rows(cx) > 0
    }

    fn changed_rows(&self, cx: &App) -> usize {
        match &self.content {
            Content::Rows(table) => table.read(cx).delegate().changed_rows(),
            _ => 0,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.content {
            Content::Nothing => self.focus.focus(window, cx),
            Content::Design(table) => table.focus_handle(cx).focus(window, cx),
            Content::Rows(table) => table.focus_handle(cx).focus(window, cx),
        }
    }

    /// Reads everything again, unless that would lose changes.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.work.is_none() && !self.has_unsaved_rows(cx) {
            self.start(Job::Load(Vec::new()), window, cx);
        }
    }

    /// Asks the server to stop. The answer says what came of it.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        match self.work.as_ref().map(|work| &work.request) {
            Some(Some(request)) => request.cancel(),
            // The server has not seen it.
            Some(None) => {
                self.link = None;
                self.fail(Problem::from(&DriverError::cancelled()), cx);
            }
            None => {}
        }
    }

    /// Writes the changes. Says whether all are saved.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let Content::Rows(table) = &self.content else {
            return Task::ready(true);
        };
        let changes = table.read(cx).delegate().changes();
        if changes.is_empty() {
            return Task::ready(true);
        }
        let (sender, saved) = oneshot::channel();
        self.waiting.push(sender);
        if self.work.is_none() {
            self.start(Job::Save(changes), window, cx);
        }
        cx.background_spawn(async move { saved.await.unwrap_or(false) })
    }

    fn start(&mut self, task: Job, window: &mut Window, cx: &mut Context<Self>) {
        self.problem = None;
        self.work = Some(Work {
            task,
            request: None,
        });
        self.lock(true, cx);
        match &self.link {
            Some(_) => self.send(),
            None => self.connect(window, cx),
        }
        cx.notify();
    }

    fn lock(&self, locked: bool, cx: &mut Context<Self>) {
        if let Content::Rows(table) = &self.content {
            table.update(cx, |table, cx| {
                table.delegate_mut().locked = locked;
                cx.notify();
            });
        }
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // On some servers a connection sees only its own database.
        let mut connection = self.shown.connection.clone();
        connection.database = Some(self.shown.database.clone());
        let opening = self
            .connections
            .update(cx, |connections, cx| connections.open(&connection, cx));
        let events = cx.spawn_in(window, async move |this, cx| {
            let mut events = match opening.await {
                Ok((session, request, events)) => {
                    let _ = this.update(cx, |this, _| {
                        if let Some(link) = &mut this.link {
                            link.session = Some(session);
                            link.connecting = Some(request);
                        }
                    });
                    events
                }
                Err(problem) => {
                    let _ = this.update(cx, |this, cx| {
                        this.link = None;
                        this.fail(problem, cx);
                    });
                    return;
                }
            };
            while let Some(event) = events.recv().await {
                let received = this.update_in(cx, |this, window, cx| {
                    this.receive(event, window, cx);
                });
                if received.is_err() {
                    return;
                }
            }
            // The next request opens another connection.
            let _ = this.update(cx, |this, cx| {
                this.link = None;
                if this.work.is_some() {
                    this.fail(Problem::from(&DriverError::connection_lost()), cx);
                }
                cx.notify();
            });
        });
        self.link = Some(Link {
            session: None,
            connecting: None,
            connected: false,
            _events: events,
        });
    }

    /// Sends the work, if there is a connection.
    fn send(&mut self) {
        let session = self.link.as_ref().filter(|link| link.connected);
        let session = session.and_then(|link| link.session.as_ref());
        let (Some(session), Some(work)) = (session, &mut self.work) else {
            return;
        };
        let Shown {
            database, table, ..
        } = &self.shown;
        let (database, table) = (database.clone(), table.clone());
        work.request = Some(match (&work.task, self.shown.aspect) {
            (Job::Save(changes) | Job::Delete { rows: changes, .. }, _) => {
                session.save_rows(RowChanges {
                    database,
                    table,
                    changes: changes.clone(),
                })
            }
            (Job::Load(_), Aspect::Design) => session.describe_table(database, table),
            (Job::Load(_), Aspect::Rows) => session.read_rows(RowsRequest {
                database,
                table,
                limit: self.limit,
                filter: self.applied.clone(),
            }),
        });
    }

    fn receive(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let EventKind::Finished(result) = event.kind else {
            return;
        };
        let answers = |request: &RequestHandle| request.id() == event.request;
        if let Some(link) = &mut self.link
            && link
                .connecting
                .take_if(|request| answers(request))
                .is_some()
        {
            match result {
                Ok(_) => {
                    link.connected = true;
                    self.send();
                }
                Err(error) => {
                    self.link = None;
                    self.fail(Problem::from(&error), cx);
                }
            }
            cx.notify();
            return;
        }
        let work = self
            .work
            .take_if(|work| work.request.as_ref().is_some_and(answers));
        let Some(Work { task, .. }) = work else {
            return;
        };
        self.lock(false, cx);
        match (task, result) {
            (Job::Load(_), Ok(Answer::Design(design))) => {
                self.note = design.note.map(SharedString::from);
                let columns = DesignTable::new(design.columns, self.shown.connection.kind);
                let table = cx.new(|cx| {
                    TableState::new(columns, window, cx)
                        .col_movable(false)
                        .col_selectable(false)
                        .sortable(false)
                });
                self.show(Content::Design(table), window, cx);
            }
            (Job::Load(unsaved), Ok(Answer::Rows(rows))) => {
                self.show_rows(rows, unsaved, window, cx);
            }
            (Job::Save(changes), Ok(Answer::Saved(Saved { count, error }))) => {
                self.saved(changes, count, error, window, cx);
            }
            (Job::Delete { unsaved, .. }, Ok(Answer::Saved(Saved { count, error }))) => {
                self.deleted(unsaved, count, error, window, cx);
            }
            (_, Ok(_)) => self.fail(Problem::unexpected_answer(), cx),
            (Job::Delete { .. }, Err(error)) => {
                self.fail(titled(NOT_DELETED, &error), cx);
            }
            (_, Err(error)) => self.fail(Problem::from(&error), cx),
        }
        cx.notify();
    }

    fn show(&mut self, content: Content, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = match &self.content {
            Content::Nothing => self.focus.is_focused(window),
            Content::Design(table) => table.focus_handle(cx).contains_focused(window, cx),
            Content::Rows(table) => table.focus_handle(cx).contains_focused(window, cx),
        };
        self.content = content;
        if had_focus {
            self.focus(window, cx);
        }
    }

    fn show_rows(
        &mut self,
        rows: EditableRows,
        unsaved: Vec<RowChange>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.note = rows.read_only.clone().map(SharedString::from);
        let is_part = rows.rows.len() >= self.limit || self.applied.is_some();
        if std::mem::take(&mut self.added) && is_part {
            let note =
                "Saved. What was added may not be among these, because they are only a part.";
            self.note = Some(note.into());
        }
        let tab = cx.weak_entity();
        let delete = move |rows: Vec<usize>, window: &mut Window, cx: &mut App| {
            // Fails only when the tab was closed.
            let _ = tab.update(cx, |tab, cx| tab.ask_to_delete(rows, window, cx));
        };
        let mut rows = EditTable::new(rows, Rc::new(delete));
        let gone = rows.put_back(unsaved);
        if gone > 0 {
            let changes = match gone {
                1 => "1 change is gone, because its row is".to_owned(),
                _ => format!("{gone} changes are gone, because their rows are"),
            };
            let note = format!("{changes} not among these any more.");
            self.note = Some(note.into());
        }
        // The same table keeps the place it is scrolled to.
        if let Content::Rows(table) = &self.content {
            table.update(cx, |table, cx| {
                *table.delegate_mut() = rows;
                table.clear_selection(cx);
                table.refresh(cx);
            });
            return;
        }
        let table = cx.new(|cx| {
            TableState::new(rows, window, cx)
                .col_movable(false)
                .col_selectable(false)
                .sortable(false)
                .cell_selectable(true)
                .multiple(true)
        });
        self._editing = Some(cx.observe(&table, |_, _, cx| cx.notify()));
        let selecting = cx.subscribe(&table, |_, table, event, cx| {
            table.update(cx, |table, cx| row_range::follow(table, event, cx));
        });
        self._selecting = Some(selecting);
        self.show(Content::Rows(table), window, cx);
    }

    fn saved(
        &mut self,
        mut changes: Vec<RowChange>,
        count: usize,
        error: Option<DriverError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(error) = error else {
            let is_new = |change: &RowChange| matches!(change, RowChange::Insert { .. });
            self.added = changes.iter().any(is_new);
            // The server can have filled in more than was typed.
            self.tell(true);
            self.start(Job::Load(Vec::new()), window, cx);
            return;
        };
        self.tell(false);
        // Those before it are saved, and must not be written again.
        let rest = changes.split_off(count.min(changes.len()));
        let mut problem = titled(NOT_SAVED, &error);
        if count > 0 {
            let saved = Items::Documents.count(count);
            problem.message = format!("{} {saved} before it saved.", problem.message).into();
            self.start(Job::Load(rest), window, cx);
        }
        self.problem = Some(problem);
    }

    /// New rows just go. For the others the user has to agree.
    fn ask_to_delete(&mut self, rows: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Content::Rows(table) = &self.content else {
            return;
        };
        let edited = table.read(cx).delegate();
        if self.work.is_some() || !edited.can_delete(&rows) {
            return;
        }
        let deletions = edited.deletions(&rows);
        if deletions.is_empty() {
            table.update(cx, |table, cx| {
                table.delegate_mut().remove_new(&rows);
                table.clear_selection(cx);
                table.refresh(cx);
            });
            return;
        }
        let count = self.items().count(deletions.len());
        let title = format!("Delete {count} from “{}”?", self.shown.name);
        let job = Job::Delete {
            rows: deletions,
            unsaved: edited.changes_without(&rows),
        };
        let tab = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (tab, job) = (tab.clone(), job.clone());
            alert
                .title(title.clone())
                .description("This cannot be undone.")
                .footer(
                    // The first in the tab order has the focus, and Enter must not delete.
                    DialogFooter::new()
                        .child(
                            Button::new("delete-rows")
                                .danger()
                                .label("Delete")
                                .tab_index(1)
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    // Fails only when the tab was closed.
                                    let _ = tab.update(cx, |tab, cx| {
                                        if tab.work.is_none() {
                                            tab.start(job.clone(), window, cx);
                                        }
                                    });
                                }),
                        )
                        .child(
                            Button::new("keep-rows")
                                .outline()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        ),
                )
        });
    }

    fn deleted(
        &mut self,
        unsaved: Vec<RowChange>,
        count: usize,
        error: Option<DriverError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Someone who waits for these has to save them first.
        self.tell(unsaved.is_empty());
        let problem = error.map(|error| {
            let mut problem = titled(NOT_DELETED, &error);
            if count > 0 {
                let deleted = self.items().count(count);
                problem.message =
                    format!("{} {deleted} deleted before it.", problem.message).into();
            }
            problem
        });
        // Otherwise all rows are still there.
        if count > 0 || problem.is_none() {
            self.start(Job::Load(unsaved), window, cx);
        }
        self.problem = problem;
    }

    /// Tells everyone who waits for the changes how saving ended.
    fn tell(&mut self, saved: bool) {
        for waiting in self.waiting.drain(..) {
            // Nobody may be waiting any more.
            let _ = waiting.send(saved);
        }
    }

    fn fail(&mut self, mut problem: Problem, cx: &mut Context<Self>) {
        if self.is_saving() {
            problem.title = NOT_SAVED;
        }
        self.work = None;
        self.problem = Some(problem);
        self.tell(false);
        self.lock(false, cx);
        cx.notify();
    }

    /// Reads the rows that the bar asks for.
    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.work.is_some() || self.has_unsaved_rows(cx) {
            return;
        }
        let FilterChoice { column, comparison } = &self.filter;
        let value = self.value.read(cx).value().to_string();
        let is_text = match (&self.content, column) {
            (Content::Rows(table), Some(name)) => {
                let mut columns = table.read(cx).delegate().columns().iter();
                columns.any(|column| column.name == *name && column.is_text)
            }
            _ => false,
        };
        if column.is_some() && comparison.needs_value() && value.trim().is_empty() && !is_text {
            self.value.focus_handle(cx).focus(window, cx);
            return;
        }
        self.applied = column.clone().map(|column| Filter {
            column,
            comparison: *comparison,
            value,
        });
        self.start(Job::Load(Vec::new()), window, cx);
    }

    fn discard(&mut self, cx: &mut Context<Self>) {
        if let Content::Rows(table) = &self.content {
            table.update(cx, |table, cx| {
                table.delegate_mut().discard();
                table.refresh(cx);
            });
        }
        self.problem = None;
        cx.notify();
    }

    fn items(&self) -> Items {
        match self.has_documents() {
            true => Items::Documents,
            false => Items::Rows,
        }
    }

    fn has_documents(&self) -> bool {
        self.shown.connection.kind.has_documents()
    }

    fn render_reload(&self, disabled: bool, cx: &mut Context<Self>) -> Button {
        Button::new("reload-table")
            .ghost()
            .small()
            .icon(IconName::RefreshCw)
            .accessibility_label("Load Again")
            .tooltip_with_action("Load Again", &RunQuery, None)
            .disabled(disabled)
            .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx)))
    }

    /// Which rows to show. It waits while there are changes, which would be lost.
    fn render_filter(&self, disabled: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let FilterChoice { column, comparison } = &self.filter;
        let muted = cx.theme().muted_foreground;
        let tab = cx.weak_entity();
        let limit = self.limit;
        let limits = picker("row-limit", "Rows to show", limit.to_string().into())
            .outline()
            .disabled(disabled)
            .dropdown_menu({
                let tab = tab.clone();
                move |menu, _, _| {
                    LIMITS.into_iter().fold(menu, |menu, choice| {
                        let label = RowCount::Exact(choice as u64).to_string();
                        menu.item(item(&tab, label.into(), choice == limit, move |tab| {
                            tab.limit = choice;
                            true
                        }))
                    })
                }
            });
        let columns = match &self.content {
            Content::Rows(table) => {
                let columns = table.read(cx).delegate().columns().iter();
                columns.map(|column| column.name.clone()).collect()
            }
            _ => Vec::new(),
        };
        let chosen = column.clone();
        let everything = match self.has_documents() {
            true => "All documents",
            false => "All rows",
        };
        let label = chosen.clone().map_or(everything.into(), SharedString::from);
        let choose_column = picker("filter-column", "Column to compare", label)
            .outline()
            .disabled(disabled)
            .dropdown_menu({
                let tab = tab.clone();
                move |menu, _, _| {
                    let all = item(&tab, everything.into(), chosen.is_none(), |tab| {
                        tab.filter.column = None;
                        // Only what is on the screen has to change.
                        tab.applied.is_some()
                    });
                    let menu = scrolling(menu).item(all).separator();
                    columns.iter().fold(menu, |menu, column| {
                        let is_chosen = chosen.as_ref() == Some(column);
                        let name = column.clone();
                        menu.item(item(&tab, column.into(), is_chosen, move |tab| {
                            tab.filter.column = Some(name.clone());
                            false
                        }))
                    })
                }
            });
        let current = *comparison;
        let choose_comparison = picker("filter-comparison", "Comparison", sign(current).into())
            .outline()
            .disabled(disabled)
            .dropdown_menu(move |menu, _, _| {
                Comparison::ALL.into_iter().fold(menu, |menu, choice| {
                    let label = match words(choice) {
                        Some(words) => format!("{}  {words}", sign(choice)),
                        None => sign(choice).to_owned(),
                    };
                    menu.item(item(&tab, label.into(), choice == current, move |tab| {
                        tab.filter.comparison = choice;
                        false
                    }))
                })
            });
        let word = |text: &'static str| div().text_color(muted).child(text);
        h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .text_sm()
            .child(word("Max rows"))
            .child(limits)
            .child(div().w_px().h_4().bg(cx.theme().border))
            .child(word("Where"))
            .child(choose_column)
            .when(column.is_some(), |bar| {
                bar.child(choose_comparison)
                    .when(comparison.needs_value(), |bar| {
                        bar.child(
                            div().w(rems(12.)).min_w(rems(4.)).child(
                                Input::new(&self.value)
                                    .id("filter-value")
                                    .aria_label("Value to compare with")
                                    .small()
                                    .disabled(disabled),
                            ),
                        )
                    })
                    .child(
                        Button::new("apply-filter")
                            .small()
                            .outline()
                            .label("Apply")
                            .disabled(disabled)
                            .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx))),
                    )
            })
    }

    fn render_changes(
        &self,
        table: &Entity<TableState<EditTable>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let rows = table.read(cx).delegate();
        let (changed, has_new, can_insert) = (
            rows.changed_rows() > 0,
            rows.has_new_rows(),
            rows.can_insert(),
        );
        let (busy, saving) = (self.work.is_some(), self.is_saving());
        let selected = table.read(cx).selected_rows(cx);
        let can_delete = !selected.is_empty() && rows.can_delete(&selected);
        let add = table.clone();
        h_flex()
            .flex_shrink_0()
            .gap_2()
            .when(changed || has_new, |bar| {
                bar.child(
                    Button::new("discard-changes")
                        .small()
                        .ghost()
                        .label("Discard")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
                )
            })
            .when(changed, |bar| {
                bar.child(
                    Button::new("save-changes")
                        .small()
                        .primary()
                        .label(if saving { "Saving" } else { "Save" })
                        .tooltip_with_action("Write the changes", &super::SaveQuery, None)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save(window, cx).detach();
                        })),
                )
            })
            .when(can_delete, |bar| {
                bar.child(
                    Button::new("delete-selected")
                        .small()
                        .ghost()
                        .label("Delete…")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.ask_to_delete(selected.clone(), window, cx);
                        })),
                )
            })
            .child(
                Button::new("add-row")
                    .small()
                    .ghost()
                    .icon(IconName::Plus)
                    .label(match self.has_documents() {
                        true => "Add Document",
                        false => "Add Row",
                    })
                    .disabled(busy || !can_insert)
                    .on_click(move |_, window, cx| {
                        add.update(cx, |table, cx| rows::add_row(table, window, cx));
                    }),
            )
            .child(self.render_reload(busy || changed, cx))
    }

    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let bar = h_flex()
            .flex_shrink_0()
            .h_10()
            .px_2()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border);
        if self.shown.aspect == Aspect::Design {
            return bar
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .pl_1()
                        .text_sm()
                        .font_semibold()
                        .child(self.shown.name.clone()),
                )
                .child(self.render_reload(self.work.is_some(), cx));
        }
        let disabled = self.work.is_some() || self.has_unsaved_rows(cx);
        let bar = bar.child(self.render_filter(disabled, cx));
        match &self.content {
            Content::Rows(table) => bar.child(self.render_changes(&table.clone(), cx)),
            _ => bar.child(self.render_reload(disabled, cx)),
        }
    }

    fn render_messages(&self) -> Option<impl IntoElement + use<>> {
        let problem = self.problem.as_ref().map(|Problem { title, message }| {
            (
                Alert::error("problem", message.clone()).title(*title),
                *title,
            )
        });
        let label = match (&problem, &self.note) {
            (Some((_, title)), _) => SharedString::from(*title),
            (None, Some(note)) => note.clone(),
            (None, None) => return None,
        };
        let note = self.note.clone();
        Some(
            v_flex()
                .id("table-notice")
                .role(gpui_kit::Role::Group)
                .aria_label(label)
                .test_support()
                .flex_shrink_0()
                .p_2()
                .gap_2()
                .children(problem.map(|(alert, _)| alert))
                .children(note.map(|note| Alert::info("note", note))),
        )
    }

    /// How many rows there are, and how many of them were changed.
    fn render_summary(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let Content::Rows(table) = &self.content else {
            return None;
        };
        let items = self.items();
        let rows = table.read(cx).delegate();
        let mut summary = items.count(rows.len());
        if rows.len() >= self.limit {
            summary.push_str(". There can be more.");
        }
        let changed = rows.changed_rows();
        let changed = (changed > 0).then(|| format!("{} not saved", items.count(changed)));
        let label = match &changed {
            Some(changed) => format!("{summary}, {changed}"),
            None => summary.clone(),
        };
        Some(
            h_flex()
                .id("rows-summary")
                .role(gpui_kit::Role::Status)
                .aria_label(label)
                .test_support()
                .flex_shrink_0()
                .h_7()
                .px_3()
                .gap_4()
                .border_t_1()
                .border_color(cx.theme().border)
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(summary)
                .children(changed.map(|changed| {
                    let color = cx.theme().foreground;
                    div().text_color(color).font_semibold().child(changed)
                })),
        )
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = self.title();
        match &self.content {
            Content::Nothing if self.work.is_some() => h_flex()
                .size_full()
                .justify_center()
                .gap_2()
                .text_color(cx.theme().muted_foreground)
                .child(Spinner::new().small())
                .child("Loading")
                .into_any_element(),
            Content::Nothing => div().into_any_element(),
            Content::Design(table) => div()
                .size_full()
                .text_sm()
                .child(
                    DataTable::new(table)
                        .with_size(px(30.))
                        .bordered(false)
                        .accessibility_label(label),
                )
                .into_any_element(),
            Content::Rows(table) => {
                let (edit, copy) = (table.clone(), table.clone());
                row_range::watch(div(), table)
                    .size_full()
                    .text_sm()
                    .key_context(rows::KEY_CONTEXT)
                    .on_action(move |_: &EditCell, window, cx| {
                        edit.update(cx, |table, cx| rows::edit_selected(table, window, cx));
                    })
                    .on_action(move |_: &CopyResult, window, cx| {
                        copy.update(cx, |table, cx| rows::copy_selected(table, window, cx));
                    })
                    .child(
                        DataTable::new(table)
                            .with_size(px(28.))
                            .bordered(false)
                            .accessibility_label(label),
                    )
                    .into_any_element()
            }
        }
    }
}

const NOT_SAVED: &str = "Not saved";
const NOT_DELETED: &str = "Not deleted";

fn titled(title: &'static str, error: &DriverError) -> Problem {
    Problem {
        title,
        ..Problem::from(error)
    }
}

/// A choice in the bar. It says whether to read the rows again.
fn item(
    tab: &gpui_kit::WeakEntity<TableTab>,
    label: SharedString,
    chosen: bool,
    choose: impl Fn(&mut TableTab) -> bool + 'static,
) -> PopupMenuItem {
    let tab = tab.clone();
    PopupMenuItem::new(label)
        .checked(chosen)
        .on_click(move |_, window, cx| {
            // Fails only when the tab was closed.
            let _ = tab.update(cx, |tab, cx| {
                if choose(tab) {
                    tab.apply(window, cx);
                }
                cx.notify();
            });
        })
}

fn sign(comparison: Comparison) -> &'static str {
    match comparison {
        Comparison::Equal => "=",
        Comparison::NotEqual => "≠",
        Comparison::Less => "<",
        Comparison::LessOrEqual => "≤",
        Comparison::Greater => ">",
        Comparison::GreaterOrEqual => "≥",
        Comparison::Contains => "contains",
        Comparison::IsNull => "is null",
        Comparison::IsNotNull => "is not null",
    }
}

fn words(comparison: Comparison) -> Option<&'static str> {
    Some(match comparison {
        Comparison::Equal => "equal to",
        Comparison::NotEqual => "not equal to",
        Comparison::Less => "less than",
        Comparison::LessOrEqual => "less than or equal to",
        Comparison::Greater => "greater than",
        Comparison::GreaterOrEqual => "greater than or equal to",
        _ => return None,
    })
}

impl Render for TableTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("table-tab")
            .track_focus(&self.focus)
            .size_full()
            .child(self.render_bar(cx))
            .children(self.render_messages())
            .child(div().flex_1().min_h_0().child(self.render_content(cx)))
            .children(self.render_summary(cx))
    }
}
