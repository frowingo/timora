//! Rows whose cells can be changed.
//!
//! What was typed is kept next to the values that were read, until it is saved.

use std::{collections::BTreeMap, rc::Rc, sync::Arc};

use gpui_kit::{
    App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, Focusable as _,
    InteractiveElement as _, IntoElement, KeyBinding, MouseButton, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _,
    Window, actions,
    component::{
        ActiveTheme as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        dialog::DialogFooter,
        h_flex,
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem},
        table::{Column, TableDelegate, TableState},
    },
    div,
    prelude::FluentBuilder as _,
    px, rems,
};
use timora_core::{EditColumn, EditableRows, FieldChange, RowChange, Value};

use super::super::{
    result::{NUMBERS_WIDTH, ResultTable, cell, full, is_cut, lines, one_line, width},
    row_range::{Clicks, RowRange, select_row, select_to},
};

actions!(cell_editor, [EditCell, NextCell, PreviousCell, LeaveCell]);

const CELL_CONTEXT: &str = "CellEditor";
pub const KEY_CONTEXT: &str = "TableEditor";

/// The rows that decide how wide a column starts.
const MEASURED_ROWS: usize = 50;

/// A longer text, or one with several lines, is edited in a window of its own.
const LINE_LIMIT: usize = 500;

/// More than this takes the text field too long.
const TEXT_LIMIT: usize = 1_000_000;

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NextCell, Some(CELL_CONTEXT)),
        KeyBinding::new("shift-tab", PreviousCell, Some(CELL_CONTEXT)),
        KeyBinding::new("escape", LeaveCell, Some(CELL_CONTEXT)),
        KeyBinding::new("enter", EditCell, Some("TableEditor > DataTable")),
    ]);
}

pub struct EditTable {
    columns: Vec<EditColumn>,
    shown: Vec<Column>,
    rows: Vec<EditRow>,
    /// Only new rows can be edited.
    read_only: bool,
    /// While the changes are being written.
    pub locked: bool,
    editing: Option<Editing>,
    /// What the menu is about.
    clicked: Option<Clicked>,
    clicks: Clicks,
    delete: Delete,
}

/// Called with the rows that the user wants to delete.
pub type Delete = Rc<dyn Fn(Vec<usize>, &mut Window, &mut App)>;

enum Clicked {
    Cell(usize, usize),
    /// The selected rows.
    Rows(Vec<usize>),
}

#[derive(Clone)]
struct EditRow {
    /// `None` where a document does not have the field, and in a new row.
    /// Shared, so that copying can work in the background without a copy of them.
    values: Arc<Vec<Option<Value>>>,
    /// What was typed, by column. `None` is NULL.
    edits: BTreeMap<usize, Option<String>>,
    is_new: bool,
}

/// The cell with the text field.
struct Editing {
    row: usize,
    column: usize,
    input: Entity<InputState>,
    /// What was typed there earlier.
    before: Option<Option<String>>,
    _typing: Subscription,
}

type Table = TableState<EditTable>;

impl EditTable {
    pub fn new(rows: EditableRows, delete: Delete) -> Self {
        let EditableRows {
            columns,
            rows,
            read_only,
        } = rows;
        let shown = columns.iter().enumerate().map(|(index, column)| {
            let measured = rows.iter().take(MEASURED_ROWS);
            let lengths = measured.filter_map(|row| row.get(index)?.as_ref());
            let longest = lengths.map(|value| cell(value).chars().count()).max();
            let longest = longest.unwrap_or(0).max(column.name.chars().count());
            // The cells draw their own background, up to the edge.
            Column::new(index.to_string(), one_line(&column.name)).width(width(longest))
        });
        Self {
            shown: shown.collect(),
            rows: rows
                .into_iter()
                .map(|values| EditRow {
                    values: Arc::new(values),
                    edits: BTreeMap::new(),
                    is_new: false,
                })
                .collect(),
            columns,
            read_only: read_only.is_some(),
            locked: false,
            editing: None,
            clicked: None,
            clicks: Clicks::default(),
            delete,
        }
    }

    pub fn columns(&self) -> &[EditColumn] {
        &self.columns
    }

    /// The rows that were read.
    pub fn len(&self) -> usize {
        self.rows.iter().filter(|row| !row.is_new).count()
    }

    /// A new row in which nothing was typed is not one.
    pub fn changed_rows(&self) -> usize {
        let changed = self.rows.iter().filter(|row| !row.edits.is_empty());
        changed.count()
    }

    pub fn has_new_rows(&self) -> bool {
        self.rows.iter().any(|row| row.is_new)
    }

    pub fn can_insert(&self) -> bool {
        self.columns.iter().any(|column| column.can_insert)
    }

    /// What has to be written, in the order of the rows.
    pub fn changes(&self) -> Vec<RowChange> {
        self.changes_without(&[])
    }

    /// The changes of all other rows.
    pub fn changes_without(&self, rows: &[usize]) -> Vec<RowChange> {
        let others = self.rows.iter().enumerate();
        let others = others.filter(|(index, _)| !rows.contains(index));
        let changed = others.filter(|(_, row)| !row.edits.is_empty());
        let changes = changed.map(|(_, row)| {
            let fields = row.edits.iter().filter_map(|(index, after)| {
                let column = self.columns.get(*index)?;
                Some(FieldChange {
                    column: column.name.clone(),
                    type_name: column.type_name.clone(),
                    before: row.values.get(*index).cloned().flatten(),
                    after: after.clone(),
                })
            });
            let fields = fields.collect();
            match row.is_new {
                true => RowChange::Insert { fields },
                false => RowChange::Update {
                    key: self.key(row),
                    fields,
                },
            }
        });
        changes.collect()
    }

    /// Whether rows can be deleted. New ones always can, as nobody has seen them.
    pub fn can_delete(&self, rows: &[usize]) -> bool {
        let mut rows = rows.iter().filter_map(|row| self.rows.get(*row));
        !self.locked && rows.all(|row| row.is_new || !self.read_only)
    }

    /// What deletes these rows from the table, with the values that were read. New rows
    /// are not in it.
    pub fn deletions(&self, rows: &[usize]) -> Vec<RowChange> {
        let rows = rows.iter().filter_map(|row| self.rows.get(*row));
        let deletions = rows.filter(|row| !row.is_new).map(|row| {
            let columns = self.columns.iter().zip(row.values.iter());
            let others = columns.filter(|(column, _)| !column.is_key);
            RowChange::Delete {
                key: self.key(row),
                before: others
                    .filter_map(|(column, value)| Some((column.name.clone(), value.clone()?)))
                    .collect(),
            }
        });
        deletions.collect()
    }

    /// Takes away rows that were never saved.
    pub fn remove_new(&mut self, rows: &[usize]) {
        self.editing = None;
        let mut index = 0;
        self.rows.retain(|row| {
            let stays = !row.is_new || !rows.contains(&index);
            index += 1;
            stays
        });
    }

    fn key(&self, row: &EditRow) -> Vec<(String, Value)> {
        let columns = self.columns.iter().zip(row.values.iter());
        let key = columns.filter(|(column, _)| column.is_key);
        key.filter_map(|(column, value)| Some((column.name.clone(), value.clone()?)))
            .collect()
    }

    /// Puts back changes that were not saved, after the rows were read again. Returns
    /// how many rows are not there any more.
    pub fn put_back(&mut self, changes: Vec<RowChange>) -> usize {
        let mut gone = 0;
        for change in changes {
            let (row, fields) = match change {
                RowChange::Insert { fields } => {
                    self.rows.push(self.new_row());
                    (self.rows.last_mut(), fields)
                }
                RowChange::Update { key, fields } => {
                    let index = self.rows.iter().position(|row| self.key(row) == key);
                    (index.and_then(|index| self.rows.get_mut(index)), fields)
                }
                // Asked for again by the user, if still wanted.
                RowChange::Delete { .. } => continue,
            };
            let Some(row) = row else {
                gone += 1;
                continue;
            };
            for field in fields {
                let mut columns = self.columns.iter();
                if let Some(index) = columns.position(|column| column.name == field.column) {
                    row.edits.insert(index, field.after);
                }
            }
        }
        gone
    }

    /// Forgets everything that was typed.
    pub fn discard(&mut self) {
        self.editing = None;
        self.rows.retain(|row| !row.is_new);
        for row in &mut self.rows {
            row.edits.clear();
        }
    }

    fn new_row(&self) -> EditRow {
        EditRow {
            values: Arc::new(vec![None; self.columns.len()]),
            edits: BTreeMap::new(),
            is_new: true,
        }
    }

    /// The column that can be edited in this row, and the row.
    fn editable(&self, row: usize, column: usize) -> Option<(&EditRow, &EditColumn)> {
        let (row, column) = (self.rows.get(row)?, self.columns.get(column)?);
        let can_edit = match row.is_new {
            true => column.can_insert,
            false => column.can_update && !self.read_only,
        };
        (can_edit && !self.locked).then_some((row, column))
    }

    /// What was read or typed, or `None` if there is nothing.
    fn text(&self, row: usize, column: usize) -> Option<Shown<'_>> {
        self.rows.get(row)?.text(column)
    }

    /// Whether only the start of what the cell shows is loaded. It can neither be
    /// changed nor copied.
    fn is_cut(&self, row: usize, column: usize) -> bool {
        matches!(self.text(row, column), Some(Shown::Read(value)) if is_cut(value))
    }

    /// The whole text of a cell, as the text field has it.
    fn whole(&self, row: usize, column: usize) -> String {
        let row = self.rows.get(row);
        row.map(|row| row.whole(column)).unwrap_or_default()
    }

    /// Takes over what is in the text field.
    fn typed(&mut self, row: usize, column: usize, text: String) {
        let Some(known) = self.columns.get(column) else {
            return;
        };
        let Some(row) = self.rows.get_mut(row) else {
            return;
        };
        let read = row.values.get(column).and_then(Option::as_ref);
        let is_text = match read {
            Some(Value::Text(_)) => true,
            Some(Value::Null) | None => known.is_text,
            Some(_) => false,
        };
        if read.map(full).unwrap_or_default() == text {
            row.edits.remove(&column);
        } else if text.trim().is_empty() && !is_text {
            row.edits.insert(column, None);
        } else {
            row.edits.insert(column, Some(text));
        }
    }

    fn set(&mut self, row: usize, column: usize, edit: Option<Option<String>>) {
        self.editing = None;
        if let Some(row) = self.rows.get_mut(row) {
            match edit {
                Some(edit) => row.edits.insert(column, edit),
                None => row.edits.remove(&column),
            };
        }
    }

    /// The next cell to edit, also in the next rows.
    fn neighbour(&self, row: usize, column: usize, forward: bool) -> Option<(usize, usize)> {
        let width = self.columns.len();
        let start = row * width + column;
        let cell = |index: usize| (index / width, index % width);
        let can_edit = |index: &usize| {
            let (row, column) = cell(*index);
            self.editable(row, column).is_some()
        };
        let found = match forward {
            true => (start + 1..self.rows.len() * width).find(can_edit),
            false => (0..start).rev().find(can_edit),
        };
        found.map(cell)
    }
}

impl EditTable {
    fn delete_item(&self, rows: Vec<usize>, menu: PopupMenu) -> PopupMenu {
        if !self.can_delete(&rows) {
            return menu;
        }
        let mut chosen = rows.iter().filter_map(|row| self.rows.get(*row));
        let all_new = chosen.all(|row| row.is_new);
        let label = match (all_new, rows.len()) {
            (true, 1) => "Remove New Row",
            (true, _) => "Remove New Rows",
            (false, 1) => "Delete Row…",
            (false, _) => "Delete Rows…",
        };
        let delete = self.delete.clone();
        menu.separator()
            .item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                delete(rows.clone(), window, cx);
            }))
    }
}

impl EditRow {
    fn text(&self, column: usize) -> Option<Shown<'_>> {
        match (self.edits.get(&column), self.values.get(column)?) {
            (Some(Some(text)), _) => Some(Shown::Typed(text)),
            (Some(None), _) | (None, Some(Value::Null)) => Some(Shown::Null),
            (None, Some(value)) => Some(Shown::Read(value)),
            (None, None) => None,
        }
    }

    fn whole(&self, column: usize) -> String {
        match self.text(column) {
            Some(Shown::Typed(text)) => text.to_owned(),
            Some(Shown::Read(value)) => full(value),
            Some(Shown::Null) | None => String::new(),
        }
    }
}

impl RowRange for EditTable {
    fn clicks(&mut self) -> &mut Clicks {
        &mut self.clicks
    }
}

/// What a cell shows.
enum Shown<'a> {
    Read(&'a Value),
    Typed(&'a str),
    Null,
}

/// Adds a row at the end and starts with its first cell.
pub fn add_row(table: &mut Table, window: &mut Window, cx: &mut Context<Table>) {
    let rows = table.delegate_mut();
    let row = rows.new_row();
    rows.rows.push(row);
    let row = rows.rows.len() - 1;
    let mut columns = 0..rows.columns.len();
    let first = columns.find(|column| rows.editable(row, *column).is_some());
    table.refresh(cx);
    table.scroll_to_row(row, cx);
    if let Some(column) = first {
        edit(table, row, column, window, cx);
    }
}

/// Edits the selected cell.
pub fn edit_selected(table: &mut Table, window: &mut Window, cx: &mut Context<Table>) {
    // The key can come from the text field.
    if table.delegate().editing.is_some() {
        return;
    }
    if let Some((row, column)) = selected(table) {
        edit(table, row, column, window, cx);
    }
}

/// Copies the selected rows, or else the selected cell.
pub fn copy_selected(table: &Table, window: &mut Window, cx: &mut App) {
    let rows = table.selected_rows(cx);
    if !rows.is_empty() {
        copy_rows(table.delegate(), &rows, window, cx);
        return;
    }
    if let Some((row, column)) = selected(table) {
        if table.delegate().is_cut(row, column) {
            window.open_alert_dialog(cx, |alert, _, _| {
                alert
                    .title("This value is too long to copy here")
                    .description("Read it with a query, and export the result.")
            });
            return;
        }
        let text = table.delegate().whole(row, column);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
}

/// As they are on the screen, with what was typed.
fn copy_rows(table: &EditTable, rows: &[usize], window: &mut Window, cx: &mut App) {
    let columns = table.columns.len();
    let is_cut = |row: &usize| (0..columns).any(|column| table.is_cut(*row, column));
    if rows.iter().any(is_cut) {
        window.open_alert_dialog(cx, |alert, _, _| {
            alert
                .title("Some of these values are too long to copy here")
                .description("Read them with a query, and export the result.")
        });
        return;
    }
    let rows = rows.iter().filter_map(|row| table.rows.get(*row));
    let rows: Vec<EditRow> = rows.cloned().collect();
    // Values can be megabytes long.
    let text = cx.background_spawn(async move {
        let cells = |row: &EditRow| (0..columns).map(|column| row.whole(column)).collect();
        lines(rows.iter().map(cells))
    });
    cx.spawn(async move |cx| {
        let text = text.await;
        cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
    })
    .detach();
}

/// Selects the rows up to this one instead of editing it.
fn select_rows_to(table: &mut Table, row: usize, window: &mut Window, cx: &mut Context<Table>) {
    leave(table, window, cx);
    select_to(table, row, cx);
}

/// The table keeps a right click on a cell to itself and shows no menu for it, so
/// every cell has the menu.
fn menu_of(
    row: usize,
    cx: &Context<Table>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
    let table = cx.entity();
    move |menu, window, cx| {
        table.update(cx, |table, cx| {
            table.delegate_mut().context_menu(row, menu, window, cx)
        })
    }
}

/// A right click on a selected row is about all of them.
fn selected_with(table: &Table, row: usize, cx: &App) -> Option<Clicked> {
    let rows = table.is_row_selected(row, cx);
    rows.then(|| Clicked::Rows(table.selected_rows(cx)))
}

fn selected(table: &Table) -> Option<(usize, usize)> {
    let (row, column) = table.selected_cell()?;
    Some((row, ResultTable::data_column(column)?))
}

/// Puts a text field into a cell, if it can be changed.
fn edit(
    table: &mut Table,
    row: usize,
    column: usize,
    window: &mut Window,
    cx: &mut Context<Table>,
) {
    table.delegate_mut().editing = None;
    table.set_selected_cell(row, column + 1, cx);
    cx.notify();
    let rows = table.delegate();
    let Some((_, known)) = rows.editable(row, column) else {
        return;
    };
    let text = rows.whole(row, column);
    if text.len() > TEXT_LIMIT {
        let title = format!("“{}” is too long to edit here", known.name);
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .title(title.clone())
                .description("Change it with a query.")
        });
        return;
    }
    if text.len() > LINE_LIMIT || text.contains(['\n', '\r']) {
        edit_in_dialog(row, column, known.name.clone(), text, window, cx);
        return;
    }
    let before = rows.rows.get(row).and_then(|row| row.edits.get(&column));
    let before = before.cloned();
    let hint = known.type_name.clone();
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(hint)
            .default_value(text)
    });
    let typing = cx.subscribe_in(&input, window, move |table, input, event, window, cx| {
        match event {
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                table.delegate_mut().typed(row, column, text);
            }
            InputEvent::PressEnter { .. } => leave(table, window, cx),
            InputEvent::Blur => {
                let editing = &mut table.delegate_mut().editing;
                editing.take_if(|editing| editing.input == *input);
            }
            InputEvent::Focus => {}
        }
        cx.notify();
    });
    input.focus_handle(cx).focus(window, cx);
    table.delegate_mut().editing = Some(Editing {
        row,
        column,
        input,
        before,
        _typing: typing,
    });
}

/// Ends editing. What was typed stays.
fn leave(table: &mut Table, window: &mut Window, cx: &mut Context<Table>) {
    table.delegate_mut().editing = None;
    table.focus_handle(cx).focus(window, cx);
    cx.notify();
}

fn edit_in_dialog(
    row: usize,
    column: usize,
    name: String,
    text: String,
    window: &mut Window,
    cx: &mut Context<Table>,
) {
    let input = cx.new(|cx| TextareaState::new(window, cx).default_value(text.clone()));
    // The field can have changed the line breaks.
    let shown = input.read(cx).value();
    let windows_breaks = text.contains("\r\n") && !shown.contains('\r');
    let table = cx.weak_entity();
    input.focus_handle(cx).focus(window, cx);
    window.open_dialog(cx, move |dialog, _, _| {
        let (table, edited, shown) = (table.clone(), input.clone(), shown.clone());
        dialog
            .title(format!("Edit “{name}”"))
            .w(px(640.))
            .child(Textarea::new(&input).h(px(320.)).aria_label(name.clone()))
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("cancel")
                            .outline()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(Button::new("apply").primary().label("Apply").on_click(
                        move |_, window, cx| {
                            window.close_dialog(cx);
                            let text = edited.read(cx).value();
                            if text == shown {
                                return;
                            }
                            let text = match windows_breaks {
                                true => text.replace('\n', "\r\n"),
                                false => text.to_string(),
                            };
                            // Fails only when the tab was closed.
                            let _ = table.update(cx, |table, cx| {
                                table.delegate_mut().typed(row, column, text);
                                cx.notify();
                            });
                        },
                    )),
            )
    });
}

impl TableDelegate for EditTable {
    fn columns_count(&self, _: &App) -> usize {
        self.shown.len() + 1
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, index: usize, _: &App) -> Column {
        match ResultTable::data_column(index) {
            Some(index) => self.shown.get(index).cloned().unwrap_or_default().p_0(),
            None => Column::new("row-number", "")
                .width(px(NUMBERS_WIDTH))
                .fixed_left()
                .resizable(false)
                .selectable(false)
                .p_0(),
        }
    }

    fn render_th(
        &mut self,
        index: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let column = ResultTable::data_column(index);
        let name = column.and_then(|column| self.shown.get(column));
        let is_key = column.and_then(|column| self.columns.get(column));
        let is_key = is_key.is_some_and(|column| column.is_key);
        h_flex()
            .size_full()
            .px_2()
            .gap_1()
            .when(is_key, |this| {
                this.child(crate::icons::key().xsmall().text_color(cx.theme().primary))
            })
            .children(name.map(|column| div().min_w_0().truncate().child(column.name.clone())))
    }

    fn render_td(
        &mut self,
        row: usize,
        column: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let is_new = self.rows.get(row).is_some_and(|row| row.is_new);
        let Some(column) = ResultTable::data_column(column) else {
            return h_flex()
                .id(("row-number", row))
                .test_support()
                .size_full()
                .justify_end()
                .pr_2()
                .bg(cx.theme().table_head)
                .text_color(cx.theme().table_head_foreground)
                .child(match is_new {
                    true => SharedString::from("*"),
                    false => (row + 1).to_string().into(),
                })
                .on_click(cx.listener(move |table, event, window, cx| {
                    cx.stop_propagation();
                    leave(table, window, cx);
                    select_row(table, row, event, cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |table, _, _, cx| {
                        if !table.is_row_selected(row, cx) {
                            table.set_selected_rows([row], cx);
                        }
                        table.delegate_mut().clicked = selected_with(table, row, cx);
                    }),
                )
                .context_menu(menu_of(row, cx))
                .into_any_element();
        };
        let editing = self.editing.as_ref();
        if let Some(editing) = editing.filter(|cell| (cell.row, cell.column) == (row, column)) {
            let label = self.columns.get(column).map(|column| column.name.clone());
            return div()
                .key_context(CELL_CONTEXT)
                .size_full()
                .flex()
                .items_center()
                .bg(cx.theme().background)
                .on_action(cx.listener(|table, _: &NextCell, window, cx| {
                    go(table, true, window, cx);
                }))
                .on_action(cx.listener(|table, _: &PreviousCell, window, cx| {
                    go(table, false, window, cx);
                }))
                .on_action(cx.listener(|table, _: &LeaveCell, window, cx| {
                    if let Some(editing) = table.delegate_mut().editing.take() {
                        let rows = table.delegate_mut();
                        rows.set(editing.row, editing.column, editing.before);
                    }
                    leave(table, window, cx);
                }))
                // The table would take a click for one on the cell.
                .id("editing")
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    Input::new(&editing.input)
                        .id("cell-input")
                        .aria_label(label.unwrap_or_default())
                        .appearance(false)
                        .small(),
                )
                .into_any_element();
        }
        let shown = self.text(row, column);
        let muted = cx.theme().muted_foreground;
        let is_edited = self
            .rows
            .get(row)
            .is_some_and(|row| row.edits.contains_key(&column));
        let known = self.columns.get(column);
        // A new row says where the server decides.
        let is_set = is_new && known.is_some_and(|column| !column.can_insert);
        let (text, is_quiet) = match shown {
            Some(Shown::Read(value)) => (cell(value).into(), false),
            Some(Shown::Typed(text)) => (one_line(text), false),
            Some(Shown::Null) => ("NULL".into(), true),
            None if is_set => ("Automatic".into(), true),
            None => (SharedString::default(), true),
        };
        div()
            .id(("edit-cell", column))
            .test_support()
            .size_full()
            .px_2()
            .flex()
            .items_center()
            .when(is_edited, |cell| {
                cell.bg(cx.theme().warning.opacity(0.18))
                    .border_l_2()
                    .border_color(cx.theme().warning)
            })
            .on_click(cx.listener(move |table, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                if event.modifiers().shift {
                    select_rows_to(table, row, window, cx);
                    return;
                }
                edit(table, row, column, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |table, _, _, cx| {
                    let rows = selected_with(table, row, cx);
                    table.delegate_mut().clicked = rows.or(Some(Clicked::Cell(row, column)));
                }),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(is_quiet, |text| text.italic().text_color(muted))
                    .child(text),
            )
            .context_menu(menu_of(row, cx))
            .into_any_element()
    }

    fn cell_label(&self, row: usize, column: usize, cx: &App) -> Option<SharedString> {
        ResultTable::data_column(column)?;
        Some(self.cell_text(row, column, cx).into())
    }

    fn cell_text(&self, row: usize, column: usize, _: &App) -> String {
        let column = ResultTable::data_column(column);
        match column.and_then(|column| self.text(row, column)) {
            Some(Shown::Read(value)) => cell(value),
            Some(Shown::Typed(text)) => one_line(text).into(),
            Some(Shown::Null) => "NULL".into(),
            None => String::new(),
        }
    }

    fn context_menu(
        &mut self,
        _: usize,
        menu: PopupMenu,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let table = cx.weak_entity();
        let (row, column) = match &self.clicked {
            None => return menu,
            Some(Clicked::Cell(row, column)) => (*row, *column),
            Some(Clicked::Rows(rows)) => {
                let copied = rows.clone();
                let menu = menu.item(PopupMenuItem::new("Copy").on_click(move |_, window, cx| {
                    if let Some(table) = table.upgrade() {
                        table.update(cx, |table, cx| {
                            copy_rows(table.delegate(), &copied, window, cx);
                        });
                    }
                }));
                return self.delete_item(rows.clone(), menu);
            }
        };
        let item = move |label: &'static str, action: fn(&mut EditTable, usize, usize)| {
            let table = table.clone();
            PopupMenuItem::new(label).on_click(move |_, _, cx| {
                // Fails only when the tab was closed.
                let _ = table.update(cx, |table, cx| {
                    action(table.delegate_mut(), row, column);
                    table.refresh(cx);
                });
            })
        };
        if self.is_cut(row, column) {
            let menu =
                menu.item(PopupMenuItem::new("Too long to copy or edit here").disabled(true));
            return self.delete_item(vec![row], menu);
        }
        let text = self.whole(row, column);
        let menu = menu.item(PopupMenuItem::new("Copy").on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        }));
        let Some((edited, known)) = self.editable(row, column) else {
            return self.delete_item(vec![row], menu);
        };
        let is_edited = edited.edits.contains_key(&column);
        let menu = menu
            .separator()
            .when(known.nullable, |menu| {
                menu.item(item("Set to NULL", |rows, row, column| {
                    let was_null = matches!(rows.text(row, column), Some(Shown::Null));
                    if !was_null {
                        let read = rows.rows.get(row).and_then(|row| row.values.get(column));
                        let is_back = matches!(read, Some(Some(Value::Null)));
                        rows.set(row, column, (!is_back).then_some(None));
                    }
                }))
            })
            .when(known.is_text, |menu| {
                menu.item(item("Set to Empty Text", |rows, row, column| {
                    rows.set(row, column, Some(Some(String::new())));
                }))
            })
            .when(is_edited, |menu| {
                menu.item(item("Undo This Change", |rows, row, column| {
                    rows.set(row, column, None);
                }))
            });
        self.delete_item(vec![row], menu)
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        h_flex()
            .size_full()
            .justify_center()
            .pt(rems(1.))
            .text_color(cx.theme().muted_foreground)
            .child("Nothing found")
    }
}

/// Goes on with the cell before or after the one that is being edited.
fn go(table: &mut Table, forward: bool, window: &mut Window, cx: &mut Context<Table>) {
    let rows = table.delegate();
    let Some(editing) = &rows.editing else {
        return;
    };
    match rows.neighbour(editing.row, editing.column, forward) {
        Some((row, column)) => {
            table.scroll_to_col(column + 1, cx);
            edit(table, row, column, window, cx);
        }
        None => leave(table, window, cx),
    }
}
