//! What a run produced: its results, its messages and how it ended.

use std::{
    mem,
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, DismissEvent, Entity, EventEmitter,
    Focusable as _, InteractiveElement as _, IntoElement, ListAlignment, ListState,
    ParentElement as _, Pixels, Point, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, TestSupportExt as _, Window, anchored,
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
        alert::Alert,
        button::{Button, ButtonGroup, ButtonVariants as _},
        h_flex,
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
        spinner::Spinner,
        tab::{Tab, TabBar},
        table::{DataTable, TableEvent, TableState},
        v_flex,
    },
    deferred, div, list,
    prelude::FluentBuilder as _,
    px, rems,
};
use timora_core::{
    DriverError, ErrorKind, MESSAGE_LIMIT, MessageKind, QueryEvent, RESULT_LIMIT, RowCount,
};

use super::{
    CopyAsJson, CopyResult, CopyWithNames, OpenCellJson,
    export::{self, FileKind, Saved, Unfinished},
    json_view::JsonView,
    result::{FIELD_LIMIT, Items, OpenJson, Part, ResultTable, Sorted, one_line},
    row_range, text_file,
};

/// More results than this get a menu, because their tabs do not fit.
const TABS_WITHOUT_MENU: usize = 6;

const COMPLETED: &str = "Completed";

pub struct Output {
    results: Vec<ResultView>,
    /// The user wants to see documents as JSON. Stays for the next runs.
    as_json: bool,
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
    /// The request units that the run used, if the database charges for them.
    charge: Option<f64>,
    /// The rows end there because they are too large, not because they are too many.
    is_too_large: bool,
    /// Updates the time while a query runs.
    clock: Task<()>,
    cell_menu: Option<CellMenu>,
    export: Export,
}

struct ResultView {
    table: Entity<TableState<ResultTable>>,
    /// `None` until the user wants to see it.
    json: Option<Entity<JsonView>>,
    _changes: [Subscription; 3],
}

/// The menu of a cell. The table only offers one for rows.
struct CellMenu {
    view: Entity<PopupMenu>,
    position: Point<Pixels>,
    _closed: Subscription,
}

/// A result and the file it should go to.
#[derive(Clone)]
pub struct ResultToExport {
    /// Among the results of the run.
    pub index: usize,
    /// The rows that are loaded.
    pub part: Part,
    pub kind: FileKind,
    /// Only the start of some values is loaded.
    pub is_cut: bool,
    /// A suggestion.
    name: String,
}

/// The user wants a file with more rows than are loaded.
pub struct ExportAll(pub ResultToExport);

impl EventEmitter<ExportAll> for Output {}

/// The user wants to see this JSON in a tab. An error says why that is not possible.
pub struct ShowJson(pub Result<String, SharedString>);

impl EventEmitter<ShowJson> for Output {}

/// Something to know about what the user just did.
pub struct Hint(pub SharedString);

impl EventEmitter<Hint> for Output {}

/// `None` if the user cancelled.
pub type ExportEnd = Result<Option<Saved>, String>;

/// Outlives the run, so that running another query does not stop it.
#[derive(Default)]
struct Export {
    progress: Option<Exporting>,
    ended: Option<Result<Saved, String>>,
    /// The request units that reading everything again used.
    charge: Option<f64>,
    /// Writes rows that are loaded. The tab does it for all others.
    task: Option<Task<()>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Exporting {
    /// The user is choosing a file.
    Choosing,
    /// So many have arrived from the server.
    Items(Items, usize),
    Cancelling,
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
    pub fn is_running(&self) -> bool {
        matches!(self.status, Status::Running { .. })
    }

    pub fn is_empty(&self) -> bool {
        self.results.is_empty() && self.messages.is_empty()
    }

    pub fn new() -> Self {
        Self {
            results: Vec::new(),
            as_json: false,
            messages: Vec::new(),
            message_list: ListState::new(0, ListAlignment::Top, px(200.)),
            shown: Shown::Result(0),
            picked: false,
            status: Status::Idle,
            rows: 0,
            row_limit: None,
            charge: None,
            is_too_large: false,
            clock: Task::ready(()),
            cell_menu: None,
            export: Export::default(),
        }
    }

    /// Clears the last run and starts the clock.
    pub fn start(&mut self, phase: Phase, cx: &mut Context<Self>) {
        *self = Self {
            export: mem::take(&mut self.export),
            as_json: self.as_json,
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
            QueryEvent::Charged(units) => self.charge = Some(units),
            QueryEvent::MessageLimitReached => self.note(format!(
                "Only the first {} messages are shown.",
                count(MESSAGE_LIMIT)
            )),
            QueryEvent::ResultLimitReached => self.note(format!(
                "Only the first {} results are shown.",
                count(RESULT_LIMIT)
            )),
            QueryEvent::RowLimitReached(limit) | QueryEvent::SizeLimitReached(limit) => {
                self.row_limit = Some(limit);
                self.is_too_large = matches!(event, QueryEvent::SizeLimitReached(_));
                self.complete(cx);
                self.note(format!(
                    "{} Any results after them are left out.",
                    self.limit_text(limit, cx)
                ));
            }
        }
        self.update_json(window, cx);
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
        self.complete(cx);
        self.clock = Task::ready(());
        if let Some(units) = self.charge {
            self.note(format!("This query used {}.", request_units(units)));
        }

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

    /// No more rows arrive for the results so far.
    fn complete(&self, cx: &mut Context<Self>) {
        for result in &self.results {
            result.table.update(cx, |table, cx| {
                table.delegate_mut().complete();
                cx.notify();
            });
        }
    }

    fn add_result(&mut self, result: ResultTable, window: &mut Window, cx: &mut Context<Self>) {
        self.complete(cx);
        let table = cx.new(|cx| {
            TableState::new(result, window, cx)
                .col_movable(false)
                .col_selectable(false)
                .sortable(false)
                .cell_selectable(true)
                .multiple(true)
        });
        self.results.push(ResultView {
            _changes: [
                cx.subscribe_in(&table, window, Self::on_table_event),
                cx.subscribe(&table, |this, table, OpenJson(row, column), cx| {
                    this.open_json(&table, *row, *column, cx);
                }),
                cx.subscribe(&table, |this, table, _: &Sorted, cx| {
                    let mut results = this.results.iter_mut();
                    if let Some(result) = results.find(|result| result.table == table) {
                        // It is written again in the new order.
                        result.json = None;
                    }
                    cx.notify();
                }),
            ],
            table,
            json: None,
        });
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
        table.update(cx, |table, cx| row_range::follow(table, event, cx));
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
        let items = table.read(cx).delegate().items();
        let is_json = selected_json(table, cx).is_some();
        let view = PopupMenu::build(window, cx, |menu, _, _| {
            let menu = menu.action_context(focus.clone()).when(is_json, |menu| {
                menu.menu("Open as JSON", Box::new(OpenCellJson))
                    .separator()
            });
            copy_menu(menu, items)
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
            Shown::Result(index) => Some((index, &self.results.get(index)?.table)),
            Shown::Messages => None,
        }
    }

    fn shows_documents(&self, cx: &App) -> bool {
        self.shown_result()
            .is_some_and(|(_, table)| table.read(cx).delegate().items() == Items::Documents)
    }

    /// What the results of the run consist of.
    fn items(&self, cx: &App) -> Items {
        let mut results = self.results.iter();
        let documents =
            |result: &ResultView| result.table.read(cx).delegate().items() == Items::Documents;
        match !self.results.is_empty() && results.all(documents) {
            true => Items::Documents,
            false => Items::Rows,
        }
    }

    fn show_as_json(&mut self, as_json: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.as_json = as_json;
        self.update_json(window, cx);
        cx.notify();
    }

    /// Writes the JSON again if it is on the screen and documents were added.
    fn update_json(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Shown::Result(index) = self.shown else {
            return;
        };
        if !self.as_json || !self.shows_documents(cx) {
            return;
        }
        let Some(result) = self.results.get_mut(index) else {
            return;
        };
        let json = result
            .json
            .get_or_insert_with(|| cx.new(|cx| JsonView::new(window, cx)));
        let table = result.table.read(cx).delegate();
        if json.read(cx).is_behind(table.len()) {
            let part = table.part(None, None);
            json.update(cx, |json, cx| json.show(part, window, cx));
        }
    }

    /// Shows the JSON of a cell in a tab of its own.
    fn open_json(
        &self,
        table: &Entity<TableState<ResultTable>>,
        row: usize,
        column: usize,
        cx: &mut Context<Self>,
    ) {
        let table = table.read(cx).delegate();
        if table.is_cut(row, column) {
            let why = "This value is too long to open. Export the result to get all of it.";
            cx.emit(ShowJson(Err(why.into())));
            return;
        }
        let part = table.json_part(row, column);
        // Values can be megabytes long.
        let text = cx.background_spawn(async move { part.json_of_cell() });
        cx.spawn(async move |this, cx| {
            let text = text.await;
            let text = match text.len() as u64 > text_file::MAX_SIZE {
                true => Err("This value is too long to open. Copy or export it instead.".into()),
                false => Ok(text),
            };
            // Fails only when the tab was closed.
            let _ = this.update(cx, |_, cx| cx.emit(ShowJson(text)));
        })
        .detach();
    }

    /// Copies the selected rows, or else the selected cell, as this text.
    fn copy(
        &mut self,
        text: impl FnOnce(&Part) -> String + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some((_, table)) = self.shown_result() else {
            return;
        };
        let table = table.read(cx);
        let part = match table.selected_cell() {
            Some((row, column)) => {
                let table = table.delegate();
                table.part(Some(&[row]), ResultTable::data_column(column))
            }
            None => table.delegate().part(Some(&table.selected_rows(cx)), None),
        };
        if part.len() == 0 {
            return;
        }
        // Values can be megabytes long.
        let text = cx.background_spawn(async move { (text(&part), part.is_cut()) });
        cx.spawn(async move |this, cx| {
            let (text, is_cut) = text.await;
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
            if is_cut {
                let hint = "Values that are too long are not loaded completely, so only their \
                            start was copied. Export the result to get all of them.";
                // Fails only when the tab was closed.
                let _ = this.update(cx, |_, cx| cx.emit(Hint(hint.into())));
            }
        })
        .detach();
    }

    /// Exports all rows of the shown result.
    fn start_export(&mut self, kind: FileKind, window: &mut Window, cx: &mut Context<Self>) {
        let Some((index, table)) = self.shown_result() else {
            return;
        };
        let name = match self.results.len() {
            1 => "Result".into(),
            _ => format!("Result {}", index + 1),
        };
        let table = table.read(cx).delegate();
        let what = ResultToExport {
            index,
            part: table.part(None, None),
            kind,
            is_cut: table.cut_values() > 0,
            name: format!("{name}.{}", kind.extension()),
        };
        // Only the last result can be incomplete.
        let last = index + 1 == self.results.len();
        match self.status {
            _ if what.is_cut || last && self.row_limit.is_some() => cx.emit(ExportAll(what)),
            Status::Ended { how, .. } if last && how != COMPLETED => {
                let why = "The query did not finish, so rows may be missing.";
                self.confirm(what, why.into(), window, cx);
            }
            _ => self.export_loaded(what, cx),
        }
    }

    /// Asks before exporting less than everything.
    pub fn confirm(
        &mut self,
        what: ResultToExport,
        why: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, what) = (this.clone(), what.clone());
            alert
                .title(format!("Export only {}?", what.part.count()))
                .description(why.clone())
                .show_cancel(true)
                .ok_text("Export")
                .on_ok(move |_, _, cx| {
                    // Fails only when the tab was closed.
                    let _ = this.update(cx, |this, cx| this.export_loaded(what.clone(), cx));
                    true
                })
        });
    }

    /// Exports the rows that are loaded.
    pub fn export_loaded(&mut self, what: ResultToExport, cx: &mut Context<Self>) {
        self.charge_export(None);
        let chosen = ask_for_path(&what, cx);
        let unfinished = cx.default_global::<Unfinished>().clone();
        self.show_export(Exporting::Choosing, cx);
        self.export.task = Some(cx.spawn(async move |this, cx| {
            let ended = match chosen.await {
                Ok(Some(path)) => {
                    let save =
                        async move { export::save(&what.part, &path, what.kind, &unfinished) };
                    cx.background_spawn(save).await.map(Some)
                }
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| this.end_export(ended, cx));
        }));
    }

    pub fn charge(&self) -> Option<f64> {
        self.charge
    }

    pub fn charge_export(&mut self, units: Option<f64>) {
        self.export.charge = units;
    }

    pub fn show_export(&mut self, progress: Exporting, cx: &mut Context<Self>) {
        self.export.progress = Some(progress);
        self.export.ended = None;
        cx.notify();
    }

    pub fn end_export(&mut self, ended: ExportEnd, cx: &mut Context<Self>) {
        self.export = Export {
            ended: ended.transpose(),
            charge: self.export.charge,
            ..Export::default()
        };
        cx.notify();
    }

    fn fill(&self, cx: &mut Context<Self>, add: impl FnOnce(&mut ResultTable) -> bool) {
        if let Some(result) = self.results.last() {
            result.table.update(cx, |table, cx| {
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
            .h(rems(2.375))
            .flex_shrink_0()
            .items_center()
            .px_4()
            .menu(results > TABS_WITHOUT_MENU)
            .selected_index(selected)
            .on_click(cx.listener(move |this, index: &usize, window, cx| {
                this.picked = true;
                this.shown = match *index < results {
                    true => Shown::Result(*index),
                    false => Shown::Messages,
                };
                this.update_json(window, cx);
                cx.notify();
            }))
            .children(
                titles
                    .chain(["Messages".into()])
                    .map(|title| Tab::new().label(title)),
            )
            .suffix(
                h_flex()
                    .gap_1()
                    .children(self.shows_documents(cx).then(|| self.render_views(cx)))
                    .child(self.render_export(cx)),
            )
    }

    /// Documents can be read in two ways.
    fn render_views(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = |id: &'static str, label: &'static str, selected| {
            Button::new(id).label(label).selected(selected)
        };
        ButtonGroup::new("document-views")
            .ghost()
            .small()
            .child(view("show-table", "Table", !self.as_json))
            .child(view("show-json", "JSON", self.as_json))
            .on_click(cx.listener(|this, clicked: &Vec<usize>, window, cx| {
                if let Some(index) = clicked.first() {
                    this.show_as_json(*index == 1, window, cx);
                }
            }))
    }

    fn render_export(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let running = matches!(self.status, Status::Running { .. });
        let exporting = self.export.progress.is_some();
        let documents = self.shows_documents(cx);
        let this = cx.weak_entity();
        Button::new("export-result")
            .ghost()
            .small()
            .label("Export")
            .tooltip(match documents {
                true => "Save all documents of this result as a file",
                false => "Save all rows of this result as a file",
            })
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
                    .when(documents, |menu| menu.item(item("JSON…", FileKind::Json)))
            })
    }

    /// How the last export ended.
    fn render_export_notice(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (alert, label) = match self.export.ended.as_ref()? {
            Ok(saved) => {
                let mut text = format!(
                    "Exported {} to {}",
                    saved.items.count(saved.rows),
                    saved.path.display()
                );
                if let Some(units) = self.export.charge {
                    text.push_str(&format!(". Reading them used {}", request_units(units)));
                }
                if saved.sheets > 1 {
                    text.push_str(&format!(
                        ". They are on {} sheets, because an Excel sheet has room for 1,048,576 \
                         rows.",
                        saved.sheets
                    ));
                }
                if saved.cut > 0 {
                    let values = match saved.cut {
                        1 => "1 value was".into(),
                        cut => format!("{} values were", count(cut)),
                    };
                    text.push_str(&format!(
                        ". {values} longer than a cell can be in Excel and had to be cut. A CSV \
                         file has no such limit."
                    ));
                }
                let text = SharedString::from(text);
                let alert = match saved.cut {
                    0 => Alert::info("alert", text.clone()),
                    _ => Alert::warning("alert", text.clone()),
                };
                (alert, text)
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

    fn render_export_progress(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let label = SharedString::from(match self.export.progress? {
            Exporting::Choosing => return None,
            Exporting::Items(items, number) => {
                let all = match items {
                    Items::Rows => "rows",
                    Items::Documents => "documents",
                };
                format!("Exporting all {all} · {} so far", count(number))
            }
            Exporting::Cancelling => "Cancelling the export".into(),
        });
        Some(
            h_flex()
                .id("export-progress")
                .role(gpui_kit::Role::Status)
                .aria_label(label.clone())
                .test_support()
                .flex_shrink_0()
                .px_3()
                .py_1()
                .gap_2()
                .text_xs()
                .border_b_1()
                .border_color(cx.theme().border)
                .text_color(cx.theme().muted_foreground)
                .child(Spinner::new().xsmall())
                .child(label),
        )
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let running = matches!(self.status, Status::Running { .. });
        let placeholder = match self.shown {
            Shown::Result(index) => match self.results.get(index) {
                Some(ResultView {
                    json: Some(json), ..
                }) if self.as_json => return json.clone().into_any_element(),
                Some(ResultView { table: shown, .. }) => {
                    let table = DataTable::new(shown)
                        .with_size(px(28.))
                        .bordered(false)
                        .accessibility_label(format!("Result {}", index + 1));
                    return row_range::watch(div(), shown)
                        .size_full()
                        .text_sm()
                        .on_action(cx.listener(|this, _: &CopyResult, _, cx| {
                            this.copy(|part| part.to_clipboard(false), cx);
                        }))
                        .on_action(cx.listener(|this, _: &CopyWithNames, _, cx| {
                            this.copy(|part| part.to_clipboard(true), cx);
                        }))
                        .on_action(cx.listener(|this, _: &CopyAsJson, _, cx| {
                            this.copy(Part::to_json, cx);
                        }))
                        .on_action(cx.listener(|this, _: &OpenCellJson, _, cx| {
                            let Some((_, table)) = this.shown_result() else {
                                return;
                            };
                            if let Some((row, column)) = selected_json(table, cx) {
                                this.open_json(table, row, column, cx);
                            }
                        }))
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

    /// How the run is going or went, for example `Completed`, `3 rows` and
    /// `0.52 s`.
    pub fn summary(&self, cx: &App) -> Option<Vec<String>> {
        let (state, time) = match self.status {
            Status::Idle => return None,
            Status::Running {
                phase: Phase::Connecting,
                ..
            } => return Some(vec![Phase::Connecting.name().into()]),
            Status::Running { phase, since } => {
                (phase.name(), format!("{} s", since.elapsed().as_secs()))
            }
            Status::Ended { how, after } => (how, duration(after)),
        };
        let rows = self.items(cx).count(self.rows);
        let rows = match self.results.len() {
            0 => None,
            1 => Some(rows),
            results => Some(format!("{rows} in {results} results")),
        };
        let charge = self.charge.map(request_units);
        let parts = [Some(state.to_owned()), rows, Some(time), charge];
        Some(parts.into_iter().flatten().collect())
    }

    fn limit_text(&self, limit: usize, cx: &App) -> String {
        let shown = format!("Only the first {} are shown", self.items(cx).count(limit));
        match self.is_too_large {
            true => format!("{shown}, because they take a lot of memory."),
            false => format!("{shown}."),
        }
    }

    /// What of the result is not shown.
    fn render_limit(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let limit = self.row_limit.map(|limit| {
            let text = self.limit_text(limit, cx);
            // The driver reads on, so that the statements that follow still run.
            match self.status {
                Status::Running { .. } => format!("{text} The query is still running."),
                _ => text,
            }
        });
        // The table has room for the fields that come first.
        let shown = self.shown_result();
        let shown = shown.map(|(_, table)| table.read(cx).delegate());
        // Only the last result can be incomplete.
        let last = matches!(self.shown, Shown::Result(index) if index + 1 == self.results.len());
        let sorted = shown.and_then(ResultTable::sorted_by);
        let sorted = sorted.filter(|_| last && self.row_limit.is_some());
        let sorted = sorted.map(|name| {
            format!(
                "They are sorted by “{}”, without those that are not loaded. To sort \
                 everything, do it in the query. An export of everything has the order of the \
                 query.",
                one_line(name)
            )
        });
        let left_out = shown.is_some_and(ResultTable::leaves_out_fields) && !self.as_json;
        let left_out = left_out
            .then(|| format!("Only the first {FIELD_LIMIT} fields have a column. JSON shows all."));
        let cut = match shown.map_or(0, ResultTable::cut_values) {
            0 => None,
            1 => Some("Only the start of 1 long value is loaded. An export has all of it.".into()),
            values => Some(format!(
                "Only the start of {} long values is loaded. An export has all of them.",
                count(values)
            )),
        };
        let parts: Vec<_> = [limit, sorted, left_out, cut]
            .into_iter()
            .flatten()
            .collect();
        if parts.is_empty() {
            return None;
        }
        let limit = SharedString::from(parts.join(" "));
        Some(
            h_flex()
                .id("result-limit")
                .role(gpui_kit::Role::Status)
                .aria_label(limit.clone())
                .test_support()
                .flex_shrink_0()
                .px_3()
                .py_1()
                .gap_2()
                .text_xs()
                .border_t_1()
                .border_color(cx.theme().border)
                .text_color(cx.theme().warning)
                .child(Icon::new(IconName::TriangleAlert).xsmall())
                .child(limit),
        )
    }
}

impl Render for Output {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(self.render_tabs(cx))
            .children(self.render_export_progress(cx))
            .children(self.render_export_notice(cx))
            .child(div().flex_1().min_h_0().child(self.render_content(cx)))
            .children(self.render_limit(cx))
            .children(self.cell_menu.as_ref().map(|menu| {
                let place = anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.));
                deferred(place.child(menu.view.clone())).with_priority(1)
            }))
    }
}

/// The row and the column of the selected cell, if it holds JSON.
fn selected_json(table: &Entity<TableState<ResultTable>>, cx: &App) -> Option<(usize, usize)> {
    let table = table.read(cx);
    let (row, column) = table.selected_cell()?;
    let column = ResultTable::data_column(column)?;
    table
        .delegate()
        .is_json(row, column)
        .then_some((row, column))
}

pub fn copy_menu(menu: PopupMenu, items: Items) -> PopupMenu {
    menu.menu("Copy", Box::new(CopyResult))
        .menu("Copy with Column Names", Box::new(CopyWithNames))
        .when(items == Items::Documents, |menu| {
            menu.menu("Copy as JSON", Box::new(CopyAsJson))
        })
}

/// Shows the save dialog. The answer is `None` if the user closed it.
pub fn ask_for_path(
    what: &ResultToExport,
    cx: &App,
) -> impl Future<Output = Result<Option<PathBuf>, String>> + use<> {
    let folder = dirs::document_dir().or_else(dirs::home_dir);
    let chosen = cx.prompt_for_new_path(&folder.unwrap_or_default(), Some(&what.name));
    async move {
        match chosen.await {
            Ok(Ok(path)) => Ok(path),
            Ok(Err(error)) => Err(format!("The save dialog did not open: {error}")),
            Err(_) => Ok(None),
        }
    }
}

pub fn source(code: Option<u32>, line: Option<u32>) -> SharedString {
    let code = code.map(|code| format!(" {code}"));
    let line = line.map(|line| format!(", line {line}"));
    format!(
        "Error{}{}",
        code.unwrap_or_default(),
        line.unwrap_or_default()
    )
    .into()
}

fn count(number: usize) -> String {
    RowCount::Exact(number as u64).to_string()
}

/// `1,234.50 RUs`, as the Azure portal writes them.
pub fn request_units(units: f64) -> String {
    let text = format!("{units:.2}");
    let (whole, cents) = text.split_once('.').unwrap_or((&text, "00"));
    let whole = whole.parse().map_or(whole.to_owned(), count);
    format!("{whole}.{cents} RUs")
}

fn duration(time: Duration) -> String {
    match time.as_secs() {
        seconds @ 60.. => format!("{} min {:02} s", seconds / 60, seconds % 60),
        _ => format!("{:.2} s", time.as_secs_f64()),
    }
}
