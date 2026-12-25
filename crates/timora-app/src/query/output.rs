//! What a run produced: its results, its messages and how it ended.

use std::{
    mem,
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui_kit::{
    AnyElement, AppContext as _, ClipboardItem, Context, DismissEvent, Entity, Focusable as _,
    InteractiveElement as _, IntoElement, ListAlignment, ListState, ParentElement as _, Pixels,
    Point, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window, anchored,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
        alert::Alert,
        button::{Button, ButtonVariants as _},
        h_flex,
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
        spinner::Spinner,
        tab::{Tab, TabBar},
        table::{DataTable, TableEvent, TableState},
        v_flex,
    },
    deferred, div, list,
    prelude::FluentBuilder as _,
    px,
};
use timora_core::{
    DriverError, ErrorKind, MESSAGE_LIMIT, MessageKind, QueryEvent, RESULT_LIMIT, RowCount,
};

use super::{
    CopyResult, CopyWithNames,
    export::{self, FileKind, Saved},
    result::{Part, ResultTable},
};

/// More results than this get a menu, because their tabs do not fit.
const TABS_WITHOUT_MENU: usize = 6;

const COMPLETED: &str = "Completed";

pub struct Output {
    results: Vec<Entity<TableState<ResultTable>>>,
    messages: Vec<Message>,
    /// Draws only the visible messages.
    message_list: ListState,
    shown: Shown,
    /// The user picked `shown` during this run, so it stays.
    picked: bool,
    status: Status,
    /// Rows of all results.
    rows: usize,
    row_limit: Option<usize>,
    /// Updates the time while a query runs.
    clock: Task<()>,
    cell_menu: Option<CellMenu>,
    export: Export,
    _selections: Vec<Subscription>,
}

/// The menu of a cell. The table only offers one for rows.
struct CellMenu {
    view: Entity<PopupMenu>,
    position: Point<Pixels>,
    _closed: Subscription,
}

/// Outlives the run, so that running another query does not stop it.
#[derive(Default)]
struct Export {
    /// From the save dialog until the file is written.
    running: Option<Task<()>>,
    ended: Option<Result<Saved, String>>,
}

struct Message {
    kind: MessageKind,
    /// The number and the line of an error.
    source: Option<SharedString>,
    text: SharedString,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
    Result(usize),
    Messages,
}

enum Status {
    Idle,
    Running { phase: Phase, since: Instant },
    Ended { how: &'static str, after: Duration },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Connecting,
    Running,
    Cancelling,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Connecting => "Connecting",
            Self::Running => "Running",
            Self::Cancelling => "Cancelling",
        }
    }
}

impl Output {
    pub fn new() -> Self {
        Self {
            results: Vec::new(),
            messages: Vec::new(),
            message_list: ListState::new(0, ListAlignment::Top, px(200.)),
            shown: Shown::Result(0),
            picked: false,
            status: Status::Idle,
            rows: 0,
            row_limit: None,
            clock: Task::ready(()),
            cell_menu: None,
            export: Export::default(),
            _selections: Vec::new(),
        }
    }

    /// Clears the last run and starts the clock.
    pub fn start(&mut self, phase: Phase, cx: &mut Context<Self>) {
        *self = Self {
            export: mem::take(&mut self.export),
            ..Self::new()
        };
        self.status = Status::Running {
            phase,
            since: Instant::now(),
        };
        self.clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        cx.notify();
    }

    pub fn set_phase(&mut self, next: Phase, cx: &mut Context<Self>) {
        if let Status::Running { phase, since } = &mut self.status {
            // Connecting is not part of how long the query took.
            if *phase == Phase::Connecting {
                *since = Instant::now();
            }
            *phase = next;
        }
        cx.notify();
    }

    pub fn receive(&mut self, event: QueryEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            QueryEvent::TableStarted(columns) => {
                self.add_result(ResultTable::new(columns), window, cx);
            }
            QueryEvent::DocumentsStarted => {
                self.add_result(ResultTable::documents(), window, cx);
            }
            QueryEvent::Rows(rows) => {
                self.rows += rows.len();
                self.fill(cx, |result| result.add(rows));
            }
            QueryEvent::Documents(documents) => {
                self.rows += documents.len();
                self.fill(cx, |result| result.add_documents(documents));
            }
            QueryEvent::Message(message) => self.add_message(Message {
                kind: message.kind,
                source: (message.kind == MessageKind::Error)
                    .then(|| source(message.code, message.line)),
                text: message.text.into(),
            }),
            QueryEvent::MessageLimitReached => self.note(format!(
                "Only the first {} messages are shown.",
                count(MESSAGE_LIMIT)
            )),
            QueryEvent::ResultLimitReached => self.note(format!(
                "Only the first {} results are shown.",
                count(RESULT_LIMIT)
            )),
            QueryEvent::RowLimitReached(limit) => {
                self.row_limit = Some(limit);
                self.note(format!(
                    "{} Any results after them are left out.",
                    limit_text(limit)
                ));
            }
        }
        cx.notify();
    }

    /// Ends the run. What arrived before an error stays.
    pub fn finish(&mut self, result: Result<(), DriverError>, cx: &mut Context<Self>) {
        let Status::Running { phase, since } = self.status else {
            return;
        };
        let how = match &result {
            Ok(()) => COMPLETED,
            Err(error) if error.kind == ErrorKind::Cancelled => "Cancelled",
            Err(_) => "Failed",
        };
        let after = match phase {
            Phase::Connecting => Duration::ZERO,
            _ => since.elapsed(),
        };
        self.status = Status::Ended { how, after };
        self.clock = Task::ready(());

        match result {
            Ok(()) if self.results.is_empty() => {
                if self.messages.is_empty() {
                    self.note("The query completed without results.".into());
                }
                self.suggest(Shown::Messages);
            }
            Ok(()) => {}
            Err(error) => {
                let cancelled = error.kind == ErrorKind::Cancelled;
                self.add_message(Message {
                    kind: match cancelled {
                        true => MessageKind::Info,
                        false => MessageKind::Error,
                    },
                    source: (!cancelled).then(|| source(error.code, error.line)),
                    text: error.message.into(),
                });
                if !cancelled || self.results.is_empty() {
                    self.suggest(Shown::Messages);
                }
            }
        }
        cx.notify();
    }

    fn add_result(&mut self, result: ResultTable, window: &mut Window, cx: &mut Context<Self>) {
        let table = cx.new(|cx| {
            TableState::new(result, window, cx)
                .col_movable(false)
                .col_selectable(false)
                .sortable(false)
                .cell_selectable(true)
                .multiple(true)
        });
        self._selections
            .push(cx.subscribe_in(&table, window, Self::on_table_event));
        self.results.push(table);
        self.suggest(Shown::Result(0));
    }

    /// A right click selects what it hits, unless that is selected already.
    fn on_table_event(
        &mut self,
        table: &Entity<TableState<ResultTable>>,
        event: &TableEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match *event {
            TableEvent::RightClickedRow(Some(row)) => table.update(cx, |table, cx| {
                if !table.is_row_selected(row, cx) {
                    table.set_selected_rows([row], cx);
                }
            }),
            TableEvent::RightClickedCell(row, column) => {
                table.update(cx, |table, cx| {
                    if !table.is_row_selected(row, cx) {
                        table.set_selected_cell(row, column, cx);
                    }
                });
                self.open_cell_menu(table, window, cx);
            }
            _ => {}
        }
    }

    fn open_cell_menu(
        &mut self,
        table: &Entity<TableState<ResultTable>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = table.focus_handle(cx);
        // The commands of the menu go to the table, where they are handled.
        focus.focus(window, cx);
        let view = PopupMenu::build(window, cx, |menu, _, _| {
            copy_menu(menu.action_context(focus.clone()))
        });
        view.focus_handle(cx).focus(window, cx);
        self.cell_menu = Some(CellMenu {
            _closed: cx.subscribe_in(
                &view,
                window,
                move |this, _, _: &DismissEvent, window, cx| {
                    this.cell_menu = None;
                    focus.focus(window, cx);
                    cx.notify();
                },
            ),
            view,
            position: window.mouse_position(),
        });
        cx.notify();
    }

    fn shown_result(&self) -> Option<(usize, &Entity<TableState<ResultTable>>)> {
        match self.shown {
            Shown::Result(index) => Some((index, self.results.get(index)?)),
            Shown::Messages => None,
        }
    }

    /// Copies the selected rows, or else the selected cell.
    fn copy(&mut self, with_names: bool, cx: &mut Context<Self>) {
        let Some((_, table)) = self.shown_result() else {
            return;
        };
        let table = table.read(cx);
        let part = match table.selected_cell() {
            Some((row, column)) => table.delegate().part(Some(&[row]), Some(column)),
            None => table.delegate().part(Some(&table.selected_rows(cx)), None),
        };
        if part.len() == 0 {
            return;
        }
        // Values can be megabytes long.
        let text = cx.background_spawn(async move { part.to_clipboard(with_names) });
        cx.spawn(async move |_, cx| {
            let text = text.await;
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
        })
        .detach();
    }

    /// Why the file will not have everything the query returned.
    fn missing(&self, index: usize) -> Option<String> {
        // Only the last result can be incomplete.
        if index + 1 != self.results.len() {
            return None;
        }
        if let Some(limit) = self.row_limit {
            return Some(format!(
                "The query returned more, but Timora loads only the first {} rows of a query. \
                 The file will have the rows that are shown.",
                count(limit)
            ));
        }
        match self.status {
            Status::Ended { how, .. } if how != COMPLETED => Some(
                "The query did not finish, so rows may be missing. The file will have the rows \
                 that are shown."
                    .into(),
            ),
            _ => None,
        }
    }

    fn start_export(&mut self, kind: FileKind, window: &mut Window, cx: &mut Context<Self>) {
        let Some((index, table)) = self.shown_result() else {
            return;
        };
        let part = table.read(cx).delegate().part(None, None);
        let name = match self.results.len() {
            1 => "Result".into(),
            _ => format!("Result {}", index + 1),
        };
        let name = format!("{name}.{}", kind.extension());
        let Some(missing) = self.missing(index) else {
            self.choose_file(part, name, kind, cx);
            return;
        };
        let title = match part.len() {
            1 => "Export only 1 row?".into(),
            rows => SharedString::from(format!("Export only {} rows?", count(rows))),
        };
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, part, name) = (this.clone(), part.clone(), name.clone());
            alert
                .title(title.clone())
                .description(missing.clone())
                .show_cancel(true)
                .ok_text("Export")
                .on_ok(move |_, _, cx| {
                    // Fails only when the tab was closed.
                    let _ = this.update(cx, |this, cx| {
                        this.choose_file(part.clone(), name.clone(), kind, cx);
                    });
                    true
                })
        });
    }

    fn choose_file(&mut self, part: Part, name: String, kind: FileKind, cx: &mut Context<Self>) {
        let folder = dirs::document_dir().or_else(dirs::home_dir);
        let chosen = cx.prompt_for_new_path(&folder.unwrap_or_default(), Some(&name));
        self.export.ended = None;
        self.export.running = Some(cx.spawn(async move |this, cx| {
            let ended = match chosen.await {
                Ok(Ok(Some(path))) => Some(write(part, path, kind, cx).await),
                Ok(Err(error)) => Some(Err(format!("The save dialog did not open: {error}"))),
                Ok(Ok(None)) | Err(_) => None,
            };
            let _ = this.update(cx, |this, cx| {
                this.export = Export {
                    running: None,
                    ended,
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn fill(&self, cx: &mut Context<Self>, add: impl FnOnce(&mut ResultTable) -> bool) {
        if let Some(result) = self.results.last() {
            result.update(cx, |table, cx| {
                if add(table.delegate_mut()) {
                    table.refresh(cx);
                }
                cx.notify();
            });
        }
    }

    fn add_message(&mut self, message: Message) {
        let end = self.messages.len();
        self.messages.push(message);
        self.message_list.splice(end..end, 1);
    }

    fn note(&mut self, text: String) {
        self.add_message(Message {
            kind: MessageKind::Info,
            source: None,
            text: text.into(),
        });
    }

    fn suggest(&mut self, shown: Shown) {
        if !self.picked {
            self.shown = shown;
        }
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // There is a tab for results before there are any.
        let results = self.results.len().max(1);
        let selected = match self.shown {
            Shown::Result(index) => index,
            Shown::Messages => results,
        };
        let titles = (1..=results).map(|number| match results {
            1 => SharedString::from("Results"),
            _ => format!("Result {number}").into(),
        });
        TabBar::new("output-tabs")
            .underline()
            .small()
            .px_2()
            .menu(results > TABS_WITHOUT_MENU)
            .selected_index(selected)
            .on_click(cx.listener(move |this, index: &usize, _, cx| {
                this.picked = true;
                this.shown = match *index < results {
                    true => Shown::Result(*index),
                    false => Shown::Messages,
                };
                cx.notify();
            }))
            .children(
                titles
                    .chain(["Messages".into()])
                    .map(|title| Tab::new().label(title)),
            )
            .suffix(self.render_export(cx))
    }

    fn render_export(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let running = matches!(self.status, Status::Running { .. });
        let exporting = self.export.running.is_some();
        let this = cx.weak_entity();
        Button::new("export-result")
            .ghost()
            .small()
            .label("Export")
            .tooltip("Save this result as a file")
            .dropdown_caret(true)
            .loading(exporting)
            .disabled(running || exporting || self.shown_result().is_none())
            .dropdown_menu(move |menu, _, _| {
                let item = |label: &'static str, kind| {
                    let this = this.clone();
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        // Fails only when the tab was closed.
                        let _ = this.update(cx, |this, cx| this.start_export(kind, window, cx));
                    })
                };
                menu.item(item("Excel…", FileKind::Excel))
                    .item(item("CSV…", FileKind::Csv))
            })
    }

    /// How the last export ended.
    fn render_export_notice(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (alert, label) = match self.export.ended.as_ref()? {
            Ok(Saved { path, cut: 0 }) => {
                let text = SharedString::from(format!("Exported to {}", path.display()));
                (Alert::info("alert", text.clone()), text)
            }
            Ok(Saved { path, cut }) => {
                let values = match cut {
                    1 => "1 value was".into(),
                    _ => format!("{} values were", count(*cut)),
                };
                let text = SharedString::from(format!(
                    "Exported to {}. {values} longer than a cell can be in Excel and had to be \
                     cut. A CSV file has no such limit.",
                    path.display()
                ));
                (Alert::warning("alert", text.clone()), text)
            }
            Err(error) => {
                let text = SharedString::from(error);
                (
                    Alert::error("alert", text.clone()).title("Result not exported"),
                    text,
                )
            }
        };
        Some(
            div()
                .id("export-notice")
                .role(gpui_kit::Role::Group)
                .aria_label(label)
                .test_support()
                .flex_shrink_0()
                .p_2()
                .child(alert.on_close(cx.listener(|this, _, _, cx| {
                    this.export.ended = None;
                    cx.notify();
                }))),
        )
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let running = matches!(self.status, Status::Running { .. });
        let placeholder = match self.shown {
            Shown::Result(index) => match self.results.get(index) {
                Some(result) => {
                    let table = DataTable::new(result)
                        .small()
                        .bordered(false)
                        .accessibility_label(format!("Result {}", index + 1));
                    return div()
                        .size_full()
                        .on_action(cx.listener(|this, _: &CopyResult, _, cx| this.copy(false, cx)))
                        .on_action(
                            cx.listener(|this, _: &CopyWithNames, _, cx| this.copy(true, cx)),
                        )
                        .child(table)
                        .into_any_element();
                }
                None if running => "Waiting for results.",
                None if matches!(self.status, Status::Idle) => "Run a query to see its results.",
                None => "This query returned no results.",
            },
            Shown::Messages if !self.messages.is_empty() => {
                return list(
                    self.message_list.clone(),
                    cx.processor(|this, index, _, cx| this.render_message(index, cx)),
                )
                .size_full()
                .py_2()
                .into_any_element();
            }
            Shown::Messages => "Server messages will appear here.",
        };
        div()
            .p_3()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(placeholder)
            .into_any_element()
    }

    fn render_message(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(message) = self.messages.get(index) else {
            return div().into_any_element();
        };
        let text = match &message.source {
            Some(source) => format!("{source}: {}", message.text).into(),
            None => message.text.clone(),
        };
        div()
            .id(("message", index))
            .role(gpui_kit::Role::ListItem)
            .aria_label(text.clone())
            .test_support()
            .px_3()
            .py_0p5()
            .text_sm()
            .when(message.kind == MessageKind::Error, |this| {
                this.text_color(cx.theme().danger)
            })
            .child(text)
            .into_any_element()
    }

    /// How the run is going or went, for example `Completed · 3 rows · 0.52 s`.
    fn summary(&self) -> Option<String> {
        let (state, time) = match self.status {
            Status::Idle => return None,
            Status::Running {
                phase: Phase::Connecting,
                ..
            } => return Some(Phase::Connecting.name().into()),
            Status::Running { phase, since } => {
                (phase.name(), format!("{} s", since.elapsed().as_secs()))
            }
            Status::Ended { how, after } => (how, duration(after)),
        };
        let rows = match (self.results.len(), self.rows) {
            (0, _) => String::new(),
            (1, 1) => " · 1 row".into(),
            (1, rows) => format!(" · {} rows", count(rows)),
            (results, rows) => format!(" · {} rows in {results} results", count(rows)),
        };
        Some(format!("{state}{rows} · {time}"))
    }

    fn render_status(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let summary = SharedString::from(self.summary()?);
        let limit = self.row_limit.map(|limit| {
            let text = limit_text(limit);
            // The driver reads on, so that the statements that follow still run.
            match self.status {
                Status::Running { .. } => format!("{text} The query is still running."),
                _ => text,
            }
        });
        let label = match &limit {
            Some(limit) => format!("{summary}. {limit}").into(),
            None => summary.clone(),
        };
        Some(
            h_flex()
                .id("query-status")
                .role(gpui_kit::Role::Status)
                .aria_label(label)
                .test_support()
                .flex_shrink_0()
                .px_3()
                .py_1()
                .gap_2()
                .text_xs()
                .border_t_1()
                .border_color(cx.theme().border)
                .text_color(cx.theme().muted_foreground)
                .when(matches!(self.status, Status::Running { .. }), |this| {
                    this.child(Spinner::new().xsmall())
                })
                .child(summary)
                .children(limit.map(|limit| div().text_color(cx.theme().warning).child(limit))),
        )
    }
}

impl Render for Output {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(self.render_tabs(cx))
            .children(self.render_export_notice(cx))
            .child(div().flex_1().min_h_0().child(self.render_content(cx)))
            .children(self.render_status(cx))
            .children(self.cell_menu.as_ref().map(|menu| {
                let place = anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.));
                deferred(place.child(menu.view.clone())).with_priority(1)
            }))
    }
}

pub fn copy_menu(menu: PopupMenu) -> PopupMenu {
    menu.menu("Copy", Box::new(CopyResult))
        .menu("Copy with Column Names", Box::new(CopyWithNames))
}

async fn write(
    part: Part,
    path: PathBuf,
    kind: FileKind,
    cx: &mut gpui_kit::AsyncApp,
) -> Result<Saved, String> {
    cx.background_spawn(async move { export::save(&part, &path, kind) })
        .await
}

fn source(code: Option<u32>, line: Option<u32>) -> SharedString {
    let code = code.map(|code| format!(" {code}"));
    let line = line.map(|line| format!(", line {line}"));
    format!(
        "Error{}{}",
        code.unwrap_or_default(),
        line.unwrap_or_default()
    )
    .into()
}

fn limit_text(limit: usize) -> String {
    format!("Only the first {} rows are shown.", count(limit))
}

fn count(number: usize) -> String {
    RowCount::Exact(number as u64).to_string()
}

fn duration(time: Duration) -> String {
    match time.as_secs() {
        seconds @ 60.. => format!("{} min {:02} s", seconds / 60, seconds % 60),
        _ => format!("{:.2} s", time.as_secs_f64()),
    }
}
