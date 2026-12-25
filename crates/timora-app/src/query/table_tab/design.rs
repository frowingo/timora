//! The columns of a table with what they allow.

use gpui_kit::{
    App, Context, IntoElement, ParentElement as _, SharedString, Styled as _, Window,
    assets::IconName,
    component::{
        ActiveTheme as _, Icon, Sizable as _, h_flex,
        table::{Column, TableDelegate, TableState},
    },
    div,
    prelude::FluentBuilder as _,
};
use timora_core::{ColumnDesign, DatabaseKind};

use super::super::result::width;

const NAME: usize = 0;
const TYPE: usize = 1;
const KEY: usize = 2;
const NULLS: usize = 3;
const DEFAULT: usize = 4;
const DETAIL: usize = 5;

pub struct DesignTable {
    columns: Vec<ColumnDesign>,
    kind: DatabaseKind,
}

impl DesignTable {
    pub fn new(columns: Vec<ColumnDesign>, kind: DatabaseKind) -> Self {
        Self { columns, kind }
    }

    fn header(&self, index: usize) -> &'static str {
        let documents = self.kind == DatabaseKind::MongoDb;
        match index {
            NAME => "Name",
            TYPE => "Type",
            KEY => "Primary key",
            NULLS if documents => "Can be missing",
            NULLS => "Allow nulls",
            DEFAULT => "Default",
            _ => "Details",
        }
    }

    fn text(&self, row: usize, column: usize) -> &str {
        let Some(design) = self.columns.get(row) else {
            return "";
        };
        let yes = |is: bool| if is { "Yes" } else { "No" };
        match column {
            NAME => &design.name,
            TYPE => &design.type_name,
            KEY => yes(design.primary_key),
            NULLS => yes(design.nullable),
            DEFAULT => design.default.as_deref().unwrap_or_default(),
            _ => &design.detail,
        }
    }
}

impl TableDelegate for DesignTable {
    fn columns_count(&self, _: &App) -> usize {
        DETAIL + 1
    }

    fn rows_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn column(&self, index: usize, _: &App) -> Column {
        let header = self.header(index);
        let rows = 0..self.columns.len();
        let lengths = rows.map(|row| self.text(row, index).chars().count());
        let longest = lengths.max().unwrap_or(0).max(header.len() + 1);
        Column::new(index.to_string(), header).width(width(longest))
    }

    fn render_td(
        &mut self,
        row: usize,
        column: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let text = SharedString::from(self.text(row, column).to_owned());
        let muted = cx.theme().muted_foreground;
        if matches!(column, KEY | NULLS) {
            let icon = match (column, &*text) {
                (_, "No") => None,
                (KEY, _) => Some(crate::icons::key().text_color(cx.theme().primary)),
                _ => Some(Icon::new(IconName::Check).text_color(muted)),
            };
            return h_flex()
                .size_full()
                .children(icon.map(|icon| icon.small()))
                .into_any_element();
        }
        div()
            .w_full()
            .truncate()
            .when(column == DETAIL, |cell| cell.text_color(muted))
            .child(text)
            .into_any_element()
    }

    fn cell_label(&self, row: usize, column: usize, _: &App) -> Option<SharedString> {
        Some(self.text(row, column).to_owned().into())
    }

    fn cell_text(&self, row: usize, column: usize, _: &App) -> String {
        self.text(row, column).to_owned()
    }
}
