//! One result of a query, shown as a table.

use std::fmt::{self, Write as _};

use gpui_kit::{
    App, Context, IntoElement, ParentElement as _, SharedString, Styled as _, Window,
    component::{
        ActiveTheme as _, h_flex,
        table::{Column, TableDelegate, TableState},
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use timora_core::{Document, Row, Value};

/// The most characters of a value a cell shows. A value can be megabytes long.
const CELL_LIMIT: usize = 300;

/// The rows that decide how wide a column starts.
const MEASURED_ROWS: usize = 50;

pub struct ResultTable {
    columns: Vec<Column>,
    rows: Vec<Row>,
}

impl ResultTable {
    pub fn new(columns: Vec<timora_core::Column>) -> Self {
        let columns = columns.into_iter().enumerate().map(|(index, column)| {
            let name = match column.name.is_empty() {
                true => "(No column name)".into(),
                false => one_line(&column.name),
            };
            let width = width(name.chars().count());
            Column::new(index.to_string(), name).width(width)
        });
        Self {
            columns: columns.collect(),
            rows: Vec::new(),
        }
    }

    /// Documents are shown as text in a single column.
    pub fn documents() -> Self {
        Self {
            columns: vec![Column::new("document", "Document").width(px(600.))],
            rows: Vec::new(),
        }
    }

    /// Adds rows. Returns whether the columns changed, which is only possible
    /// with the first ones.
    pub fn add(&mut self, rows: Vec<Row>) -> bool {
        let first = self.rows.is_empty() && !rows.is_empty();
        self.rows.extend(rows);
        if first {
            self.fit_columns();
        }
        first
    }

    pub fn add_documents(&mut self, documents: Vec<Document>) -> bool {
        let rows = documents
            .into_iter()
            .map(|document| vec![Value::Document(document)]);
        self.rows.extend(rows);
        false
    }

    fn fit_columns(&mut self) {
        for (index, column) in self.columns.iter_mut().enumerate() {
            let values = self.rows.iter().take(MEASURED_ROWS);
            let values = values.filter_map(|row| row.get(index));
            let longest = values.clone().map(|value| cell(value).chars().count());
            let longest = longest.max().unwrap_or_default();
            let numeric = values
                .clone()
                .find(|value| **value != Value::Null)
                .is_some_and(is_number);
            let mut fitted = column.clone().width(column.width.max(width(longest)));
            if numeric {
                fitted = fitted.text_right();
            }
            *column = fitted;
        }
    }

    fn value(&self, row: usize, column: usize) -> Option<&Value> {
        self.rows.get(row)?.get(column)
    }
}

/// Enough for text of this length, within reason. The user can drag it wider.
fn width(characters: usize) -> gpui_kit::Pixels {
    let characters = u16::try_from(characters).unwrap_or(u16::MAX);
    px((f32::from(characters) * 8. + 24.).clamp(64., 360.))
}

fn is_number(value: &Value) -> bool {
    matches!(value, Value::Int(_) | Value::Float(_) | Value::Decimal(_))
}

impl TableDelegate for ResultTable {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, index: usize, _: &App) -> Column {
        self.columns.get(index).cloned().unwrap_or_default()
    }

    fn render_td(
        &mut self,
        row: usize,
        column: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let value = self.value(row, column);
        div()
            .w_full()
            .truncate()
            // Text can be "NULL" too, so the difference has to be visible.
            .when(value == Some(&Value::Null), |this| {
                this.italic().text_color(cx.theme().muted_foreground)
            })
            .children(value.map(cell))
    }

    fn cell_label(&self, row: usize, column: usize, _: &App) -> Option<SharedString> {
        self.value(row, column).map(|value| cell(value).into())
    }

    fn cell_text(&self, row: usize, column: usize, _: &App) -> String {
        self.value(row, column).map(cell).unwrap_or_default()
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
            .child("No rows")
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

fn one_line(text: &str) -> SharedString {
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

/// `nested` values are inside a document or a list, where text needs quotes.
fn write_value(out: &mut Short, value: &Value, nested: bool) -> fmt::Result {
    match value {
        Value::Null if nested => out.write_str("null"),
        Value::Null => out.write_str("NULL"),
        Value::Bool(value) => write!(out, "{value}"),
        Value::Int(value) => write!(out, "{value}"),
        // Plain digits would be hundreds of zeros for the extremes.
        Value::Float(value) if *value != 0. && !(1e-5..1e15).contains(&value.abs()) => {
            write!(out, "{value:e}")
        }
        Value::Float(value) => write!(out, "{value}"),
        Value::Decimal(text) => out.write_str(text),
        Value::Text(text) | Value::DateTime(text) | Value::Id(text) if nested => {
            write!(out, "{text:?}")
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
                write!(out, "{name:?}: ")?;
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
}
