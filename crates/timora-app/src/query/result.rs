//! One result of a query, shown as a table.

use std::{
    collections::HashMap,
    fmt::{self, Write},
    ops::Range,
    sync::Arc,
};

use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Task,
    TestSupportExt as _, Window,
    assets::IconName,
    component::{
        ActiveTheme as _, Icon, Sizable as _, h_flex,
        menu::PopupMenu,
        table::{Column, TableDelegate, TableState},
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use timora_core::{Document, Row, RowCount, Value};

use super::{
    output::copy_menu,
    row_range::{Clicks, RowRange, select_row},
    sorting::{self, Sorting},
};

/// The most characters of a value a cell shows. A value can be megabytes long.
const CELL_LIMIT: usize = 300;

/// How far to look for the first and the last character of a text.
const SPACE_LIMIT: usize = 1_000;

/// The start of the name that SQL Server gives the column of `FOR JSON`.
const FOR_JSON: &str = "JSON_F52E2B61-18A1-11d1-B105-00805F49916B";

/// The rows that decide how wide a column starts.
const MEASURED_ROWS: usize = 50;

/// Room for the number of any row, next to the strip of the kit that selects a
/// row.
pub const NUMBERS_WIDTH: f32 = 36.;

/// The most fields of documents that get a column. Some collections use data as
/// names, and then every document has other fields.
pub const FIELD_LIMIT: usize = 500;

/// What a result consists of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Items {
    Rows,
    Documents,
}

impl Items {
    /// `1 row`, `2,000 documents`.
    pub fn count(self, number: usize) -> String {
        let name = match (self, number) {
            (Self::Rows, 1) => "row",
            (Self::Rows, _) => "rows",
            (Self::Documents, 1) => "document",
            (Self::Documents, _) => "documents",
        };
        format!("{} {name}", RowCount::Exact(number as u64))
    }
}

pub struct ResultTable {
    columns: Vec<Column>,
    /// The full names. A column shows only the start of a long one.
    names: Vec<String>,
    /// Shared, so that copying and exporting can work in the background without
    /// a copy of every value.
    rows: Vec<Arc<Row>>,
    /// The columns whose cells are on the right, so that digits line up. The
    /// names of all columns are on the left.
    numeric: Vec<bool>,
    /// The columns whose type is JSON.
    json: Vec<bool>,
    /// The server cuts the only value of `FOR JSON` into rows.
    is_cut_json: bool,
    /// How many values are too long, so that only their start is loaded.
    cut_values: usize,
    /// Only for documents. Each is a row with one value, and its fields are the
    /// columns.
    fields: Option<Fields>,
    clicks: Clicks,
    /// No more rows arrive. Before that they would have to move while the user reads.
    is_complete: bool,
    sorting: Option<Sorting>,
    /// Which row is at each place on the screen, if they are sorted.
    order: Option<Vec<usize>>,
    /// Finds the next order.
    sort: Task<()>,
}

#[derive(Default)]
struct Fields {
    /// The names of the columns, and which column each one is.
    known: HashMap<String, usize>,
    /// Where each document has the field of a column. Searching for it whenever a
    /// cell is drawn would take seconds for documents with many thousand fields.
    /// Columns that a document came before are missing at the end.
    places: Vec<Vec<Option<usize>>>,
    /// There are more than get a column.
    left_out: bool,
}

/// What a cell is about.
enum Cell<'a> {
    Value(&'a Value),
    /// The document does not have this field.
    Missing,
}

impl ResultTable {
    pub fn new(columns: Vec<timora_core::Column>) -> Self {
        let json = columns.iter().map(|column| {
            let is = |name: &str| column.type_name.eq_ignore_ascii_case(name);
            is("json") || is("jsonb")
        });
        let json = json.collect();
        let is_cut_json =
            matches!(columns.as_slice(), [column] if column.name.starts_with(FOR_JSON));
        let names = column_names(columns);
        let columns = names.iter().enumerate().map(|(index, name)| {
            let name = one_line(name);
            let width = header_width(&name);
            Column::new(index.to_string(), name).width(width)
        });
        Self {
            columns: columns.collect(),
            numeric: vec![false; names.len()],
            names,
            json,
            is_cut_json,
            cut_values: 0,
            rows: Vec::new(),
            fields: None,
            clicks: Clicks::default(),
            is_complete: false,
            sorting: None,
            order: None,
            sort: Task::ready(()),
        }
    }

    /// Documents have a column for each field. More are added as documents with
    /// other fields arrive.
    pub fn documents() -> Self {
        Self {
            fields: Some(Fields::default()),
            ..Self::new(Vec::new())
        }
    }

    pub fn items(&self) -> Items {
        match self.fields {
            Some(_) => Items::Documents,
            None => Items::Rows,
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Some fields have no column.
    pub fn leaves_out_fields(&self) -> bool {
        self.fields.as_ref().is_some_and(|fields| fields.left_out)
    }

    pub fn cut_values(&self) -> usize {
        self.cut_values
    }

    /// From now on the rows can be sorted.
    pub fn complete(&mut self) {
        self.is_complete = true;
    }

    /// The name of the column that the rows are sorted by.
    pub fn sorted_by(&self) -> Option<&str> {
        let column = self.sorting?.column;
        self.names.get(column).map(String::as_str)
    }

    /// The parts of one text have only one order.
    fn can_sort(&self) -> bool {
        self.is_complete && !self.is_cut_json && self.rows.len() > 1
    }

    /// The row at a place on the screen.
    fn row_at(&self, place: usize) -> Option<usize> {
        match &self.order {
            Some(order) => order.get(place).copied(),
            None => Some(place),
        }
    }

    /// Whether only the start of this value is loaded.
    pub fn is_cut(&self, row: usize, column: usize) -> bool {
        matches!(self.cell(row, column), Some(Cell::Value(value)) if is_cut(value))
    }

    /// Adds rows. Returns whether the columns changed, which is only possible
    /// with the first ones.
    pub fn add(&mut self, rows: Vec<Row>) -> bool {
        let first = self.rows.is_empty() && !rows.is_empty();
        let values = rows.iter().flatten();
        self.cut_values += values.filter(|value| is_cut(value)).count();
        self.rows.extend(rows.into_iter().map(Arc::new));
        if first {
            self.fit_columns(0..self.columns.len(), 0);
        }
        first
    }

    pub fn add_documents(&mut self, documents: Vec<Document>) -> bool {
        let (first_column, first_row) = (self.columns.len(), self.rows.len());
        let fields = self.fields.get_or_insert_default();
        for document in &documents {
            let mut places = vec![None; self.columns.len()];
            for (place, (name, _)) in document.fields.iter().enumerate() {
                if let Some(column) = fields.known.get(name) {
                    if let Some(known @ None) = places.get_mut(*column) {
                        *known = Some(place);
                    }
                    continue;
                }
                let index = self.columns.len();
                if index == FIELD_LIMIT {
                    fields.left_out = true;
                    continue;
                }
                fields.known.insert(name.clone(), index);
                places.push(Some(place));
                let column = Column::new(index.to_string(), one_line(name));
                self.columns.push(column.width(header_width(name)));
                self.names.push(name.clone());
                self.numeric.push(false);
            }
            fields.places.push(places);
        }
        let rows = documents
            .into_iter()
            .map(|document| Arc::new(vec![Value::Document(document)]));
        self.rows.extend(rows);
        let added = first_column..self.columns.len();
        self.fit_columns(added.clone(), first_row);
        !added.is_empty()
    }

    /// All of it, or only some rows or columns, in the order on the screen.
    pub fn part(&self, rows: Option<&[usize]>, columns: Option<usize>) -> Part {
        let names = self.names.iter().enumerate();
        let names = names.filter(|(index, _)| columns.is_none_or(|column| column == *index));
        Part {
            names: names.map(|(_, name)| name.clone()).collect(),
            first_column: columns.unwrap_or(0),
            only_column: columns.is_some(),
            items: self.items(),
            rows: match rows {
                None if self.order.is_none() => self.rows.clone(),
                None => self.rows_at(0..self.rows.len()),
                Some(rows) => self.rows_at(rows.iter().copied()),
            },
        }
    }

    fn rows_at(&self, places: impl Iterator<Item = usize>) -> Vec<Arc<Row>> {
        let rows = places.filter_map(|place| self.rows.get(self.row_at(place)?));
        rows.cloned().collect()
    }

    /// Whether a cell holds JSON that is worth a tab of its own.
    pub fn is_json(&self, row: usize, column: usize) -> bool {
        match self.cell(row, column) {
            Some(Cell::Value(Value::Document(_) | Value::Array(_))) => true,
            Some(Cell::Value(Value::Text(text))) => {
                self.is_cut_json || self.json.get(column) == Some(&true) || looks_like_json(text)
            }
            // The end that would tell is missing.
            Some(Cell::Value(Value::Cut { start, .. })) => match &**start {
                Value::Text(text) => {
                    self.json.get(column) == Some(&true) || json_start(text).is_some()
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// The rows with all of the JSON that a cell shows.
    pub fn json_part(&self, row: usize, column: usize) -> Part {
        match self.is_cut_json {
            true => self.part(None, Some(column)),
            false => self.part(Some(&[row]), Some(column)),
        }
    }

    /// Decides about some columns by the rows from `first` on.
    fn fit_columns(&mut self, columns: Range<usize>, first: usize) {
        for index in columns {
            let rows = first..self.rows.len().min(first + MEASURED_ROWS);
            let values = rows.filter_map(|row| match self.cell(row, index)? {
                Cell::Value(value) => Some(value),
                Cell::Missing => None,
            });
            let longest = values.clone().map(|value| cell(value).chars().count());
            let longest = longest.max().unwrap_or_default();
            let mut values = values.filter(|value| **value != Value::Null);
            let numeric = values.next().is_some_and(is_number);
            if let Some(known) = self.numeric.get_mut(index) {
                *known = numeric;
            }
            if let Some(column) = self.columns.get_mut(index) {
                *column = column.clone().width(column.width.max(width(longest)));
            }
        }
    }

    fn cell(&self, row: usize, column: usize) -> Option<Cell<'_>> {
        let row = self.row_at(row)?;
        let values = self.rows.get(row)?;
        let Some(fields) = &self.fields else {
            return values.get(column).map(Cell::Value);
        };
        self.names.get(column)?;
        let place = fields.places.get(row)?.get(column).copied().flatten();
        let field = place.and_then(|place| document(values)?.fields.get(place));
        Some(field.map_or(Cell::Missing, |(_, value)| Cell::Value(value)))
    }

    /// The start of a value. Nothing for a field that is missing.
    fn cell_start(&self, row: usize, column: usize) -> Option<String> {
        match self.cell(row, column)? {
            Cell::Missing => None,
            Cell::Value(Value::Null) if self.fields.is_some() => Some("null".into()),
            Cell::Value(value) => Some(cell(value)),
        }
    }
}

/// Whether a text is a JSON object or list, from its first and last characters. It
/// is asked for each cell that is drawn, so it cannot read all of it. Names such as
/// `[Order Details]` are not JSON.
fn looks_like_json(text: &str) -> bool {
    let last = text.ceil_char_boundary(text.len().saturating_sub(SPACE_LIMIT));
    json_start(text).is_some_and(|end| text[last..].trim_end().ends_with(end))
}

/// If a text starts like a JSON object or list, how it has to end.
fn json_start(text: &str) -> Option<char> {
    let text = text[..text.floor_char_boundary(SPACE_LIMIT)].trim_start();
    let (rest, end, may_follow) = match (text.strip_prefix('{'), text.strip_prefix('[')) {
        (Some(rest), _) => (rest, '}', "\"}"),
        (None, Some(rest)) => (rest, ']', "{[\"]-0123456789"),
        (None, None) => return None,
    };
    let follows = rest.trim_start().starts_with(|c| may_follow.contains(c));
    follows.then_some(end)
}

pub fn is_cut(value: &Value) -> bool {
    matches!(value, Value::Cut { .. })
}

fn field<'a>(row: &'a Row, name: &str) -> Option<&'a Value> {
    let mut fields = document(row)?.fields.iter();
    fields
        .find(|(field, _)| field == name)
        .map(|(_, value)| value)
}

pub fn document(row: &Row) -> Option<&Document> {
    match row.first() {
        Some(Value::Document(document)) => Some(document),
        _ => None,
    }
}

pub fn column_names(columns: Vec<timora_core::Column>) -> Vec<String> {
    let names = columns.into_iter().map(|column| match column.name {
        name if name.is_empty() => "(No column name)".into(),
        name => name,
    });
    names.collect()
}

/// Cells of a result with their column names, for use outside the interface.
#[derive(Clone)]
pub struct Part {
    pub names: Vec<String>,
    first_column: usize,
    only_column: bool,
    pub items: Items,
    rows: Vec<Arc<Row>>,
}

impl Part {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// How many rows or documents there are, in words.
    pub fn count(&self) -> String {
        self.items.count(self.len())
    }

    /// Whether only the start of some value is loaded.
    pub fn is_cut(&self) -> bool {
        self.items == Items::Rows && self.rows().flatten().any(is_cut)
    }

    /// The values of each row of a table, one for each name.
    pub fn rows(&self) -> impl Iterator<Item = &[Value]> {
        let columns = self.first_column..self.first_column + self.names.len();
        self.rows
            .iter()
            .map(move |row| row.get(columns.clone()).unwrap_or_default())
    }

    /// Whole documents. There are none in a table.
    pub fn documents(&self) -> impl Iterator<Item = &Document> {
        self.rows.iter().filter_map(|row| document(row))
    }

    /// The text of the cells of each row.
    fn texts(&self) -> impl Iterator<Item = Vec<String>> {
        let columns = self.first_column..self.first_column + self.names.len();
        self.rows.iter().map(move |row| match self.items {
            Items::Rows => {
                let cells = row.get(columns.clone()).unwrap_or_default();
                cells.iter().map(full).collect()
            }
            Items::Documents => {
                let cells = self.names.iter().map(|name| field(row, name));
                cells
                    .map(|value| value.map(full).unwrap_or_default())
                    .collect()
            }
        })
    }

    /// One document, or the value of one of its fields, as it is. Several are a
    /// list. In Extended JSON, which keeps every type.
    pub fn to_json(&self) -> String {
        let name = self.names.first().filter(|_| self.only_column);
        let values = self.rows.iter().filter_map(|row| match name {
            Some(name) => field(row, name),
            None => row.first(),
        });
        let mut values = values.map(Value::to_pretty_json);
        if self.len() == 1 {
            return values.next().unwrap_or_default();
        }
        json_list(values)
    }

    /// The JSON that is in one cell, or in the rows of `FOR JSON`, as it is.
    pub fn json_of_cell(&self) -> String {
        match self.items {
            Items::Documents => self.to_json(),
            Items::Rows => {
                let values = self.rows().flatten().map(|value| match value {
                    Value::Array(_) | Value::Document(_) => value.to_pretty_json(),
                    value => full(value),
                });
                values.collect()
            }
        }
    }

    /// The cells as text that a spreadsheet splits into cells again. A single
    /// value is left exactly as it is.
    pub fn to_clipboard(&self, with_names: bool) -> String {
        let mut text = String::new();
        if self.len() == 1 && self.names.len() == 1 && !with_names {
            let cells = self
                .texts()
                .next()
                .and_then(|cells| cells.into_iter().next());
            return cells.unwrap_or_default();
        }
        if with_names {
            add_line(&mut text, self.names.iter().cloned());
        }
        text.push_str(&lines(self.texts()));
        text
    }
}

/// Puts values that are JSON on several lines into a list.
pub fn json_list(values: impl Iterator<Item = String>) -> String {
    let mut list = String::from("[");
    for (index, value) in values.enumerate() {
        list.push_str(if index > 0 { ",\n  " } else { "\n  " });
        // Line breaks of the data are written as `\n`, so these are all ours.
        list.push_str(&value.replace('\n', "\n  "));
    }
    list.push_str(if list.len() > 1 { "\n]" } else { "]" });
    list
}

/// Rows as text that a spreadsheet splits into cells again.
pub fn lines(rows: impl Iterator<Item = Vec<String>>) -> String {
    let mut text = String::new();
    for cells in rows {
        add_line(&mut text, cells.into_iter());
    }
    // Some programs add an empty row for the last line break.
    text.pop();
    text
}

fn add_line(text: &mut String, cells: impl Iterator<Item = String>) {
    for (index, cell) in cells.enumerate() {
        if index > 0 {
            text.push('\t');
        }
        match cell.contains(['\t', '\n', '\r', '"']) {
            true => text.push_str(&quoted(&cell)),
            false => text.push_str(&cell),
        }
    }
    text.push('\n');
}

pub fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// The whole value as text. NULL is empty. What is inside of a document or a list
/// is Extended JSON, because only that keeps the types.
pub fn full(value: &Value) -> String {
    let mut text = String::new();
    match value {
        Value::Null => {}
        Value::Array(_) | Value::Document(_) => text = value.to_json(),
        // Writing to a string cannot fail.
        _ => {
            let _ = write_value(&mut text, value, false);
        }
    }
    text
}

/// With room for the arrow of a sorted column.
fn header_width(name: &str) -> gpui_kit::Pixels {
    width(name.chars().count() + 3)
}

/// Enough for text of this length, within reason. The user can drag it wider.
pub fn width(characters: usize) -> gpui_kit::Pixels {
    let characters = u16::try_from(characters).unwrap_or(u16::MAX);
    px((f32::from(characters) * 8.6 + 26.).clamp(64., 360.))
}

fn is_number(value: &Value) -> bool {
    matches!(value, Value::Int(_) | Value::Float(_) | Value::Decimal(_))
}

impl ResultTable {
    /// The first column on the screen has the numbers of the rows. This is the
    /// one of the result.
    pub fn data_column(shown: usize) -> Option<usize> {
        shown.checked_sub(1)
    }
}

impl RowRange for ResultTable {
    fn clicks(&mut self) -> &mut Clicks {
        &mut self.clicks
    }
}

/// The user wants to read the JSON of a cell. These are its row and its column.
pub struct OpenJson(pub usize, pub usize);

impl EventEmitter<OpenJson> for TableState<ResultTable> {}

/// The rows have another order.
pub struct Sorted;

impl EventEmitter<Sorted> for TableState<ResultTable> {}

/// Up, then down, then back to the order of the query.
fn sort(
    table: &mut TableState<ResultTable>,
    column: usize,
    cx: &mut Context<TableState<ResultTable>>,
) {
    let result = table.delegate();
    if !result.can_sort() {
        return;
    }
    let next = match result.sorting.filter(|sorting| sorting.column == column) {
        None => Some(false),
        Some(Sorting {
            descending: false, ..
        }) => Some(true),
        Some(_) => None,
    };
    let Some(descending) = next else {
        table.delegate_mut().sort = Task::ready(());
        show_order(table, None, cx);
        return;
    };
    let sorting = Sorting { column, descending };
    let rows = result.rows.clone();
    let places = result.fields.as_ref().map(|fields| {
        let places = fields.places.iter();
        places
            .map(|places| places.get(column).copied().flatten())
            .collect::<Vec<_>>()
    });
    // Values can be megabytes long.
    let order =
        cx.background_spawn(async move { sorting::order(&rows, places.as_deref(), sorting) });
    table.delegate_mut().sort = cx.spawn(async move |table, cx| {
        let order = order.await;
        // Fails only when the result is gone.
        let _ = table.update(cx, |table, cx| {
            show_order(table, Some((sorting, order)), cx);
        });
    });
}

fn show_order(
    table: &mut TableState<ResultTable>,
    sorted: Option<(Sorting, Vec<usize>)>,
    cx: &mut Context<TableState<ResultTable>>,
) {
    let result = table.delegate_mut();
    (result.sorting, result.order) = sorted.unzip();
    // What was selected is somewhere else now.
    result.clicks = Clicks::default();
    table.clear_selection(cx);
    table.scroll_to_row(0, cx);
    cx.emit(Sorted);
    cx.notify();
}

impl TableDelegate for ResultTable {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len() + 1
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, index: usize, _: &App) -> Column {
        match Self::data_column(index) {
            Some(index) => self.columns.get(index).cloned().unwrap_or_default(),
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
        let column = Self::data_column(index);
        let Some((column, known)) =
            column.and_then(|index| Some((index, self.columns.get(index)?)))
        else {
            return div().into_any_element();
        };
        let name = known.name.clone();
        let sorting = self.sorting.filter(|sorting| sorting.column == column);
        let header = h_flex()
            .id(("sort", column))
            .test_support()
            .size_full()
            .gap_1()
            .child(div().min_w_0().truncate().child(name.clone()))
            .children(sorting.map(|sorting| {
                let icon = match sorting.descending {
                    true => IconName::ArrowDown,
                    false => IconName::ArrowUp,
                };
                Icon::new(icon)
                    .xsmall()
                    .flex_shrink_0()
                    .text_color(cx.theme().primary)
            }));
        if !self.can_sort() {
            return header.into_any_element();
        }
        let label = match sorting {
            None => format!("Sort by {name}"),
            Some(Sorting {
                descending: false, ..
            }) => format!("Sorted by {name}, lowest first"),
            Some(_) => format!("Sorted by {name}, highest first"),
        };
        header
            .role(Role::Button)
            .aria_label(label)
            .cursor_pointer()
            .on_click(cx.listener(move |table, _, _, cx| {
                cx.stop_propagation();
                sort(table, column, cx);
            }))
            .into_any_element()
    }

    fn render_td(
        &mut self,
        row: usize,
        column: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(column) = Self::data_column(column) else {
            return h_flex()
                .id(("row-number", row))
                .test_support()
                .size_full()
                .justify_end()
                // As far down as the text of the other cells.
                .pt_0p5()
                .pr_2()
                .bg(cx.theme().table_head)
                .text_color(cx.theme().table_head_foreground)
                .child((row + 1).to_string())
                .on_click(cx.listener(move |table, event, _, cx| {
                    cx.stop_propagation();
                    select_row(table, row, event, cx);
                }))
                .into_any_element();
        };
        let is_null = matches!(self.cell(row, column), Some(Cell::Value(Value::Null)));
        let numeric = self.numeric.get(column) == Some(&true);
        if self.is_json(row, column) {
            // Only as wide as its text, so that a click next to it selects the cell.
            return h_flex()
                .w_full()
                .child(
                    div()
                        .id(("open-json", column))
                        .test_support()
                        .min_w_0()
                        .truncate()
                        .cursor_pointer()
                        .text_color(cx.theme().link)
                        .hover(|style| style.underline())
                        .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                            // With Shift it is the end of a range of rows.
                            if !event.modifiers().shift {
                                cx.emit(OpenJson(row, column));
                            }
                        }))
                        .children(self.cell_start(row, column)),
                )
                .into_any_element();
        }
        div()
            .w_full()
            .truncate()
            .when(numeric, |this| this.text_right())
            // Text can be "NULL" too, so the difference has to be visible.
            .when(is_null, |this| {
                this.italic().text_color(cx.theme().muted_foreground)
            })
            .children(self.cell_start(row, column))
            .into_any_element()
    }

    fn cell_label(&self, row: usize, column: usize, _: &App) -> Option<SharedString> {
        let column = Self::data_column(column)?;
        self.cell_start(row, column).map(SharedString::from)
    }

    fn cell_text(&self, row: usize, column: usize, _: &App) -> String {
        let column = Self::data_column(column);
        let text = column.and_then(|column| self.cell_start(row, column));
        text.unwrap_or_default()
    }

    fn context_menu(
        &mut self,
        _: usize,
        menu: PopupMenu,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        copy_menu(menu, self.items())
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        h_flex()
            .size_full()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child(match self.items() {
                Items::Rows => "No rows",
                Items::Documents => "No documents",
            })
    }
}

/// The start of a value, on one line.
pub fn cell(value: &Value) -> String {
    let mut text = Short::default();
    // Fails only when the text is long enough.
    if write_value(&mut text, value, false).is_err() {
        text.0.push('…');
    }
    text.0
}

pub fn one_line(text: &str) -> SharedString {
    cell(&Value::Text(text.to_owned())).into()
}

/// Text that refuses to grow past [`CELL_LIMIT`].
#[derive(Default)]
struct Short(String, usize);

impl fmt::Write for Short {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for character in text.chars() {
            if self.1 == CELL_LIMIT {
                return Err(fmt::Error);
            }
            self.0.push(match character.is_control() {
                true => ' ',
                false => character,
            });
            self.1 += 1;
        }
        Ok(())
    }
}

/// Enough of a text for a cell. Quoting looks at all of it before it writes anything.
fn start_of(text: &str) -> &str {
    let end = text.char_indices().nth(CELL_LIMIT + 1);
    end.map_or(text, |(end, _)| &text[..end])
}

/// `nested` values are inside a document or a list, where text needs quotes.
fn write_value(out: &mut impl Write, value: &Value, nested: bool) -> fmt::Result {
    match value {
        Value::Cut { start, .. } => write_value(out, start, nested),
        Value::Null if nested => out.write_str("null"),
        Value::Null => out.write_str("NULL"),
        Value::Bool(value) => write!(out, "{value}"),
        Value::Int(value) => write!(out, "{value}"),
        // Plain digits would be hundreds of zeros for the extremes.
        Value::Float(value) if *value != 0. && !(1e-5..1e15).contains(&value.abs()) => {
            write!(out, "{value:e}")
        }
        Value::Float(value) => write!(out, "{value}"),
        Value::Decimal(text) | Value::Other { text, .. } => out.write_str(text),
        Value::Text(text) | Value::DateTime(text) | Value::Id(text) if nested => {
            write!(out, "{:?}", start_of(text))
        }
        Value::Text(text) | Value::DateTime(text) | Value::Id(text) => out.write_str(text),
        Value::Bytes(bytes) => {
            out.write_str("0x")?;
            bytes.iter().try_for_each(|byte| write!(out, "{byte:02X}"))
        }
        Value::Array(values) => {
            out.write_str("[")?;
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    out.write_str(", ")?;
                }
                write_value(out, value, true)?;
            }
            out.write_str("]")
        }
        Value::Document(document) => {
            out.write_str("{")?;
            for (index, (name, value)) in document.fields.iter().enumerate() {
                if index > 0 {
                    out.write_str(", ")?;
                }
                write!(out, "{:?}: ", start_of(name))?;
                write_value(out, value, true)?;
            }
            out.write_str("}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_cells_stay_in_their_place() {
        let column = |name: &str| timora_core::Column {
            name: name.into(),
            type_name: "text".into(),
        };
        let text = |text: &str| Value::Text(text.into());
        let mut table = ResultTable::new(vec![column("id"), column("a\tb")]);
        let long = "x".repeat(1_000);
        table.add(vec![
            vec![Value::Int(1), text(&long)],
            vec![Value::Null, text("say \"hi\"\nçığ")],
            vec![Value::Int(3), text("")],
        ]);

        let copy =
            |rows: &[usize], column, names| table.part(Some(rows), column).to_clipboard(names);
        assert_eq!(copy(&[0], Some(1), false), long);
        assert_eq!(copy(&[1], Some(1), false), "say \"hi\"\nçığ");
        assert_eq!(copy(&[1], Some(0), false), "");
        assert_eq!(copy(&[2], Some(0), true), "id\n3");
        assert_eq!(
            copy(&[1, 2], None, true),
            "id\t\"a\tb\"\n\t\"say \"\"hi\"\"\nçığ\"\n3\t"
        );
    }

    #[test]
    fn documents_have_a_column_for_each_field() {
        let document = |fields: &[(&str, Value)]| Document {
            fields: fields
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect(),
        };
        let mut table = ResultTable::documents();
        assert!(table.add_documents(vec![document(&[("_id", Value::Int(1))])]));
        assert!(!table.add_documents(vec![document(&[("_id", Value::Int(2))])]));
        let inner = document(&[("n", Value::Int(i64::MAX)), ("t", Value::Null)]);
        assert!(table.add_documents(vec![document(&[
            ("name", Value::Text("a".into())),
            ("in", Value::Document(inner)),
            ("_id", Value::Null),
        ])]));

        assert_eq!(table.names, ["_id", "name", "in"]);
        assert_eq!(table.numeric, [true, false, false]);
        let start = |row, column| table.cell_start(row, column);
        assert_eq!(start(0, 0).as_deref(), Some("1"));
        assert_eq!(start(0, 1), None, "the field is missing");
        assert_eq!(start(2, 0).as_deref(), Some("null"));
        assert_eq!(
            start(2, 2).as_deref(),
            Some("{\"n\": 9223372036854775807, \"t\": null}")
        );

        let long = "{\"n\": {\"$numberLong\": \"9223372036854775807\"}, \"t\": null}";
        assert_eq!(table.part(Some(&[2]), Some(2)).to_clipboard(false), long);
        assert_eq!(
            table.part(Some(&[0, 2]), None).to_clipboard(true),
            format!("_id\tname\tin\n1\t\t\n\ta\t{}", quoted(long))
        );
        assert_eq!(table.part(Some(&[2]), Some(1)).to_json(), "\"a\"");
        assert_eq!(table.part(Some(&[1]), None).to_json(), "{\n  \"_id\": 2\n}");
        assert_eq!(
            table.part(Some(&[0, 1]), None).to_json(),
            "[\n  {\n    \"_id\": 1\n  },\n  {\n    \"_id\": 2\n  }\n]"
        );
    }

    #[test]
    fn values_are_short_and_on_one_line() {
        let document = Document {
            fields: vec![
                ("name".into(), Value::Text("a \"b\"".into())),
                (
                    "tags".into(),
                    Value::Array(vec![Value::Int(1), Value::Null]),
                ),
            ],
        };
        for (value, text) in [
            (Value::Null, "NULL"),
            (Value::Text(String::new()), ""),
            (Value::Text("a\nb".into()), "a b"),
            (Value::Float(0.1), "0.1"),
            (Value::Float(1e300), "1e300"),
            (Value::Float(0.), "0"),
            (Value::Bytes(vec![0, 255]), "0x00FF"),
            (
                Value::Document(document),
                r#"{"name": "a \"b\"", "tags": [1, null]}"#,
            ),
        ] {
            assert_eq!(cell(&value), text);
        }
        let long = cell(&Value::Bytes(vec![0; 1_000_000]));
        assert_eq!(long.chars().count(), CELL_LIMIT + 1);
    }

    /// Drawing a cell must not take longer for a value of many megabytes.
    #[test]
    fn a_cell_needs_only_the_start_of_a_nested_text() {
        let long = |text: &str| {
            let fields = vec![("a".into(), Value::Text(text.repeat(CELL_LIMIT * 4)))];
            Value::Document(Document { fields })
        };
        for text in ["x", "\"", "ç"] {
            let shown = cell(&long(text));
            assert_eq!(shown.chars().count(), CELL_LIMIT + 1, "{shown}");
            assert!(shown.starts_with("{\"a\": \"") && shown.ends_with('…'));
        }
        assert_eq!(start_of(&"ç".repeat(1_000_000)).len(), 2 * (CELL_LIMIT + 1));
    }

    #[test]
    fn a_value_that_was_cut_is_known() {
        let column = |name: &str| timora_core::Column {
            name: name.into(),
            type_name: "varchar".into(),
        };
        let cut = |text: &str| Value::Cut {
            start: Box::new(Value::Text(text.into())),
            size: 1 << 30,
        };
        let mut table = ResultTable::new(vec![column("a"), column("b")]);
        table.add(vec![
            vec![Value::Int(1), cut("[1, 2")],
            vec![Value::Int(2), cut("text")],
        ]);
        assert_eq!(table.cut_values(), 2);
        assert!(table.is_cut(0, 1) && !table.is_cut(0, 0));
        assert!(table.is_json(0, 1) && !table.is_json(1, 1));
        assert!(table.part(None, None).is_cut() && !table.part(None, Some(0)).is_cut());
        assert_eq!(table.part(Some(&[1]), Some(1)).to_clipboard(false), "text");
    }

    /// Data that is used as names. It took minutes when each cell searched its field.
    #[test]
    fn documents_with_many_fields_of_their_own_are_no_problem() {
        let document = |number: i64| Document {
            fields: (0..20_000)
                .map(|field| (format!("{number}-{field}"), Value::Int(field)))
                .chain([("same".into(), Value::Int(number))])
                .collect(),
        };
        let mut table = ResultTable::documents();
        // Its last field gets a column before there are too many.
        table.add_documents(vec![Document {
            fields: vec![
                ("same".into(), Value::Int(-1)),
                ("same".into(), Value::Null),
            ],
        }]);
        table.add_documents((0..20).map(document).collect());
        assert_eq!(table.names.len(), FIELD_LIMIT);
        assert!(table.leaves_out_fields());
        assert_eq!(table.cell_start(0, 0).as_deref(), Some("-1"));
        assert_eq!(table.cell_start(20, 0).as_deref(), Some("19"));
        assert_eq!(table.cell_start(1, 2).as_deref(), Some("1"));
        assert_eq!(table.cell_start(0, 2), None);
        assert_eq!(table.cell_start(2, 2), None);
    }

    #[test]
    fn knows_which_text_is_json() {
        for json in [
            "{}",
            " {\"a\": 1}\n",
            "[]",
            "[ 1, 2]",
            "[{}]",
            "[\"a\"]",
            "[-1]",
        ] {
            assert!(looks_like_json(json), "{json}");
        }
        for text in [
            "",
            "{",
            "[",
            "{a}",
            "[Order Details]",
            "[1",
            "{\"a\"",
            "1",
            "\"a\"",
        ] {
            assert!(!looks_like_json(text), "{text}");
        }
    }

    /// SQL Server cuts it after about 2,000 characters, also within a name.
    #[test]
    fn json_of_a_whole_result_is_put_together() {
        let mut table = ResultTable::new(vec![timora_core::Column {
            name: FOR_JSON.into(),
            type_name: "nvarchar".into(),
        }]);
        let parts = ["[{\"na", "me\": 1}]"];
        table.add(parts.map(|part| vec![Value::Text(part.into())]).into());
        assert!(table.is_json(0, 0) && table.is_json(1, 0));
        assert_eq!(table.json_part(1, 0).json_of_cell(), "[{\"name\": 1}]");
    }

    #[test]
    fn a_field_with_a_document_is_json() {
        let inner = Document {
            fields: vec![("b".into(), Value::Int(1))],
        };
        let fields = vec![
            ("a".into(), Value::Document(inner)),
            ("n".into(), Value::Int(1)),
        ];
        let mut table = ResultTable::documents();
        table.add_documents(vec![Document { fields }]);
        assert!(table.is_json(0, 0) && !table.is_json(0, 1));
        let json = table.json_part(0, 0).json_of_cell();
        assert!(json.starts_with("{\n  \"b\": "), "{json}");
    }
}
