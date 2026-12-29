//! Selecting rows with the mouse: a click starts, and one with Shift takes all rows
//! up to there. It works from any cell, as in Azure Data Studio.
//!
//! The kit selects one cell or some rows, but no rows from a cell on.

use gpui_kit::{
    ClickEvent, Context, Entity, InteractiveElement,
    component::table::{TableDelegate, TableEvent, TableState},
};

#[derive(Default)]
pub struct Clicks {
    /// The row that was selected last without Shift, or that has the selected cell.
    start: Option<usize>,
    /// Whether the last click was with Shift. The events of the table do not say it,
    /// and the key can be up again when they arrive.
    shift: bool,
}

/// A table with ranges of rows. It has to be inside of an element with [`watch`].
pub trait RowRange: TableDelegate + Sized {
    fn clicks(&mut self) -> &mut Clicks;
}

/// Notices whether Shift is down when the table is clicked.
pub fn watch<T: RowRange, E: InteractiveElement>(element: E, table: &Entity<TableState<T>>) -> E {
    let (click, key) = (table.clone(), table.clone());
    element
        .capture_any_mouse_down(move |event, _, cx| {
            let shift = event.modifiers.shift;
            click.update(cx, |table, _| table.delegate_mut().clicks().shift = shift);
        })
        .capture_key_down(move |_, _, cx| {
            key.update(cx, |table, _| table.delegate_mut().clicks().shift = false);
        })
}

/// Selects the rows from the start to this one, in either direction.
pub fn select_to<T: RowRange>(
    table: &mut TableState<T>,
    row: usize,
    cx: &mut Context<TableState<T>>,
) {
    let start = *table.delegate_mut().clicks().start.get_or_insert(row);
    // The kit goes on from the last one with the arrow keys.
    match start <= row {
        true => table.set_selected_rows(start..=row, cx),
        false => table.set_selected_rows((row..=start).rev(), cx),
    }
}

/// Selects rows as a click on them would.
pub fn select_row<T: RowRange>(
    table: &mut TableState<T>,
    row: usize,
    event: &ClickEvent,
    cx: &mut Context<TableState<T>>,
) {
    let modifiers = event.modifiers();
    if modifiers.shift {
        select_to(table, row, cx);
        return;
    }
    let mut rows = vec![row];
    if modifiers.secondary(cx) {
        rows = table.selected_rows(cx);
        match rows.iter().position(|selected| *selected == row) {
            Some(index) => {
                rows.remove(index);
            }
            None => rows.push(row),
        }
    }
    table.delegate_mut().clicks().start = Some(row);
    table.set_selected_rows(rows, cx);
}

/// Keeps the start, and makes a range of what a click with Shift selected.
pub fn follow<T: RowRange>(
    table: &mut TableState<T>,
    event: &TableEvent,
    cx: &mut Context<TableState<T>>,
) {
    let row = match *event {
        TableEvent::SelectCell(row, _) | TableEvent::SelectRow(row) => row,
        _ => return,
    };
    let clicks = table.delegate_mut().clicks();
    let (start, shift) = (clicks.start, std::mem::take(&mut clicks.shift));
    // The strip at the start of a row selects a range by itself, but only if it knows
    // where that starts.
    let is_range = start.is_some_and(|start| table.is_row_selected(start, cx));
    if shift && !is_range {
        select_to(table, row, cx);
    } else if !is_range || table.selected_row_count(cx) == 1 {
        table.delegate_mut().clicks().start = Some(row);
    }
}
