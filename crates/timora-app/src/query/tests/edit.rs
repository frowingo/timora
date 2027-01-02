//! The design of a table, and changing its rows.

use timora_core::{
    ColumnDesign, DriverError, EditColumn, EditableRows, ErrorKind, FieldChange, RowChange, Saved,
    TableDesign, Value,
};

use super::*;

fn setup_table(cx: &mut TestAppContext) -> (Setup, Ui, SavedConnection) {
    let setup = Setup::new();
    {
        let mut state = setup.driver.state();
        let shop = state.databases.entry("shop".into()).or_default();
        shop.insert("dbo".into(), vec![("orders".into(), 2)]);
        state.rows = Some(two_orders());
    }
    let ui = setup.open(cx);
    ui.fill_form("server", cx);
    ui.click("save-connection", cx);
    ui.click_row("server", cx);
    ui.wait_for_rows(&["server, connected", "shop"], cx);
    ui.open_tables("shop", cx);
    let rows = ["server, connected", "shop", "Tables", "orders, ~2 rows"];
    ui.wait_for_rows(&rows, cx);
    let [saved] = setup.saved().try_into().unwrap();
    (setup, ui, saved)
}

fn two_orders() -> EditableRows {
    let column = |name: &str, type_name: &str| EditColumn {
        name: name.into(),
        type_name: type_name.into(),
        is_key: name == "id",
        is_text: name == "note",
        nullable: name != "id",
        can_update: name != "id",
        can_insert: name != "id",
    };
    EditableRows {
        columns: vec![
            column("id", "int"),
            column("note", "nvarchar(50)"),
            column("amount", "int"),
        ],
        rows: vec![
            vec![
                Some(Value::Int(1)),
                Some(Value::Text("first".into())),
                Some(Value::Int(5)),
            ],
            vec![Some(Value::Int(2)), Some(Value::Null), Some(Value::Int(6))],
        ],
        read_only: None,
    }
}

fn choose(ui: &Ui, saved: &SavedConnection, item: &str, cx: &mut TestAppContext) {
    let menu = format!("menu-{}/\"shop\"/Tables/Some(\"dbo\")/\"orders\"", saved.id);
    ui.pick(gpui_kit::SharedString::from(menu), item, cx);
}

fn open_editor(cx: &mut TestAppContext) -> (Setup, Ui, SavedConnection) {
    let (setup, ui, saved) = setup_table(cx);
    choose(&ui, &saved, "Edit Data", cx);
    wait_for_label(&ui, "rows-summary", "2 rows", cx);
    (setup, ui, saved)
}

fn click_cell(ui: &Ui, row: usize, column: usize, cx: &mut TestAppContext) {
    ui.with(cx, |window, cx| {
        let cells = window.find_all_by_role(Role::GridCell);
        // The numbers of the rows are cells too.
        let center = cells[row * 4 + column + 1].bounds().center();
        click_at(center, window, cx);
    });
}

fn press(ui: &Ui, key: &str, cx: &mut TestAppContext) {
    ui.with(cx, |window, cx| window.press(key, cx));
}

fn replace(ui: &Ui, text: &str, cx: &mut TestAppContext) {
    ui.with(cx, |window, cx| {
        window.press("secondary-a", cx);
        window.input(text, cx);
    });
}

fn asked(setup: &Setup, request: &str) -> usize {
    let state = setup.driver.state();
    state.asked.iter().filter(|asked| *asked == request).count()
}

fn field(column: &str, before: Option<Value>, after: Option<&str>) -> FieldChange {
    let columns = two_orders().columns;
    let known = columns.into_iter().find(|known| known.name == column);
    FieldChange {
        column: column.into(),
        type_name: known.unwrap().type_name,
        before,
        after: after.map(str::to_owned),
    }
}

fn change_note(after: Option<&str>) -> RowChange {
    RowChange::Update {
        key: vec![("id".into(), Value::Int(1))],
        fields: vec![field("note", Some(Value::Text("first".into())), after)],
    }
}

#[gpui_kit::test]
fn the_design_shows_the_columns(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup_table(cx);
    setup.driver.state().design = Some(TableDesign {
        columns: vec![ColumnDesign {
            name: "id".into(),
            type_name: "int".into(),
            primary_key: true,
            nullable: false,
            default: Some("((1))".into()),
            detail: "Identity".into(),
        }],
        note: Some("From a sample.".into()),
    });
    choose(&ui, &saved, "Design", cx);
    ui.wait_until("the design", cx, |window| {
        !window.find_all_by_role(Role::ColumnHeader).is_empty()
    });
    let headers = [
        "Name",
        "Type",
        "Primary key",
        "Allow nulls",
        "Default",
        "Details",
    ];
    assert_eq!(column_names(&ui, cx), headers);
    let shown = ui.with(cx, |window, _| {
        let row = window.find_all_by_role(Role::Row);
        let found = row.iter().filter_map(|row| row.label());
        found.map(str::to_owned).collect::<Vec<_>>()
    });
    assert!(
        shown.contains(&"id, int, Yes, No, ((1)), Identity".to_owned()),
        "{shown:?}"
    );
    assert_eq!(
        ui.label("table-notice", cx).as_deref(),
        Some("From a sample.")
    );

    // The same table is not opened twice.
    choose(&ui, &saved, "Design", cx);
    assert_eq!(asked(&setup, "design shop dbo.orders"), 1);
    ui.click("reload-table", cx);
    ui.wait_until("another answer", cx, |_| {
        asked(&setup, "design shop dbo.orders") == 2
    });
}

#[gpui_kit::test]
fn cells_are_edited_and_saved(cx: &mut TestAppContext) {
    let (setup, ui, _) = open_editor(cx);
    assert_eq!(asked(&setup, "rows dbo.orders 200"), 1);
    assert!(!ui.has("save-changes", cx));

    // The key cannot be changed here.
    click_cell(&ui, 0, 0, cx);
    assert!(!ui.has("cell-input", cx));

    click_cell(&ui, 0, 1, cx);
    replace(&ui, "changed", cx);
    assert!(ui.has("save-changes", cx));
    // Back to what it was is no change.
    replace(&ui, "first", cx);
    assert!(!ui.has("save-changes", cx));
    replace(&ui, "changed", cx);
    press(&ui, "tab", cx);
    press(&ui, "secondary-a", cx);
    press(&ui, "backspace", cx);
    press(&ui, "enter", cx);
    assert!(!ui.has("cell-input", cx));
    assert_eq!(
        ui.label("rows-summary", cx).as_deref(),
        Some("2 rows, 1 row not saved")
    );
    let shown = labels(&ui, Role::GridCell, cx);
    assert!(shown.contains(&"changed".to_owned()), "{shown:?}");

    // What was typed goes with Escape.
    press(&ui, "enter", cx);
    replace(&ui, "77", cx);
    press(&ui, "escape", cx);

    ui.click("save-changes", cx);
    ui.wait_until("the rows again", cx, |_| {
        asked(&setup, "rows dbo.orders 200") == 2
    });
    wait_for_label(&ui, "rows-summary", "2 rows", cx);
    let saves = std::mem::take(&mut setup.driver.state().saves);
    let expected = RowChange::Update {
        key: vec![("id".into(), Value::Int(1))],
        fields: vec![
            field("note", Some(Value::Text("first".into())), Some("changed")),
            // Nothing is no number, so it is NULL.
            field("amount", Some(Value::Int(5)), None),
        ],
    };
    assert_eq!(saves.len(), 1);
    assert_eq!(saves[0].changes, [expected]);
    assert_eq!(saves[0].database, "shop");
}

#[gpui_kit::test]
fn a_new_row_is_written(cx: &mut TestAppContext) {
    let (setup, ui, _) = open_editor(cx);
    ui.click("add-row", cx);
    replace(&ui, "new", cx);
    press(&ui, "enter", cx);
    ui.command(super::super::SaveQuery, cx);
    ui.wait_until("the save", cx, |_| !setup.driver.state().saves.is_empty());
    let saves = std::mem::take(&mut setup.driver.state().saves);
    let fields = vec![field("note", None, Some("new"))];
    assert_eq!(saves[0].changes, [RowChange::Insert { fields }]);
}

#[gpui_kit::test]
fn what_was_not_saved_stays(cx: &mut TestAppContext) {
    let (setup, ui, _) = open_editor(cx);
    let error = || Some(DriverError::new(ErrorKind::Server, "Too long."));
    setup.driver.state().save_ends = Some(Saved {
        count: 0,
        error: error(),
    });
    click_cell(&ui, 0, 1, cx);
    replace(&ui, "changed", cx);
    ui.click("save-changes", cx);
    wait_for_label(&ui, "table-notice", "Not saved", cx);
    assert!(ui.has("save-changes", cx));
    assert_eq!(asked(&setup, "rows dbo.orders 200"), 1);

    // A database without a transaction: the first row is written, the second is not.
    click_cell(&ui, 1, 2, cx);
    replace(&ui, "60", cx);
    setup.driver.state().save_ends = Some(Saved {
        count: 1,
        error: error(),
    });
    ui.click("save-changes", cx);
    ui.wait_until("the rows again", cx, |_| {
        asked(&setup, "rows dbo.orders 200") == 2
    });
    wait_for_label(&ui, "rows-summary", "2 rows, 1 row not saved", cx);
    assert_eq!(ui.label("table-notice", cx).as_deref(), Some("Not saved"));
    ui.click("save-changes", cx);
    ui.wait_until("the rest", cx, |_| setup.driver.state().saves.len() == 3);
    let rest = RowChange::Update {
        key: vec![("id".into(), Value::Int(2))],
        fields: vec![field("amount", Some(Value::Int(6)), Some("60"))],
    };
    assert_eq!(setup.driver.state().saves[2].changes, [rest]);
}

#[gpui_kit::test]
fn the_bar_chooses_the_rows(cx: &mut TestAppContext) {
    let (setup, ui, _) = open_editor(cx);
    ui.pick("row-limit", "1,000", cx);
    ui.wait_until("more rows", cx, |_| {
        asked(&setup, "rows dbo.orders 1000") == 1
    });
    wait_for_label(&ui, "rows-summary", "2 rows", cx);

    ui.pick("filter-column", "amount", cx);
    ui.pick("filter-comparison", "≥  greater than or equal to", cx);
    ui.fill("filter-value", "6", cx);
    press(&ui, "enter", cx);
    ui.wait_until("some rows", cx, |_| {
        asked(&setup, "rows dbo.orders 1000 amount GreaterOrEqual 6") == 1
    });
    wait_for_label(&ui, "rows-summary", "2 rows", cx);
    ui.pick("filter-column", "All rows", cx);
    ui.wait_until("all rows", cx, |_| {
        asked(&setup, "rows dbo.orders 1000") == 2
    });
}

#[gpui_kit::test]
fn unsaved_rows_are_not_lost_silently(cx: &mut TestAppContext) {
    let (setup, ui, _) = open_editor(cx);
    click_cell(&ui, 0, 1, cx);
    replace(&ui, "changed", cx);

    ui.close_window(cx);
    let (title, _) = ui.question(cx).expect("a question");
    assert_eq!(title, "Quit without saving the changed rows?");
    ui.answer("Cancel", cx);
    assert!(ui.window_is_open(cx));

    press(&ui, "secondary-w", cx);
    let (title, _) = ui.question(cx).expect("a question");
    assert_eq!(title, "Save “orders · Edit Data” before closing?");
    ui.answer("Save", cx);
    ui.wait_until("the tab to close", cx, |window| {
        window.try_find("table-tab").is_none() && window.try_find("rows-summary").is_none()
    });
    assert_eq!(
        setup.driver.state().saves[0].changes,
        [change_note(Some("changed"))]
    );
    // Nothing is left to ask about.
    ui.quit(cx);
}

#[gpui_kit::test]
fn rows_without_a_key_are_read_only(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup_table(cx);
    let reason = "It has no primary key.";
    if let Some(rows) = &mut setup.driver.state().rows {
        rows.read_only = Some(reason.into());
    }
    choose(&ui, &saved, "Edit Data", cx);
    wait_for_label(&ui, "table-notice", reason, cx);
    click_cell(&ui, 0, 1, cx);
    assert!(!ui.has("cell-input", cx));
    ui.click("add-row", cx);
    assert!(ui.has("cell-input", cx));
}

/// Writing its start back would lose the rest.
#[gpui_kit::test]
fn a_value_that_was_cut_cannot_be_changed_or_copied(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup_table(cx);
    if let Some(rows) = &mut setup.driver.state().rows {
        rows.rows[0][1] = Some(Value::Cut {
            start: Box::new(Value::Text("x".repeat(2 * 1024 * 1024))),
            size: 1 << 30,
        });
    }
    choose(&ui, &saved, "Edit Data", cx);
    wait_for_label(&ui, "rows-summary", "2 rows", cx);

    click_cell(&ui, 0, 1, cx);
    ui.answer("OK", cx);
    press(&ui, "secondary-c", cx);
    ui.answer("OK", cx);
    assert!(cx.read_from_clipboard().is_none());
    assert_eq!(setup.driver.state().saves.len(), 0);
}

fn shift_click_cell(ui: &Ui, row: usize, column: usize, cx: &mut TestAppContext) {
    let center = ui.with(cx, |window, _| {
        let cells = window.find_all_by_role(Role::GridCell);
        cells[row * 4 + column + 1].bounds().center()
    });
    ui.shift_click_at(center, cx);
}

#[gpui_kit::test]
fn a_click_with_shift_copies_rows_instead_of_editing(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup_table(cx);
    if let Some(rows) = &mut setup.driver.state().rows {
        rows.rows.push(vec![
            Some(Value::Int(3)),
            Some(Value::Text("third".into())),
            Some(Value::Int(7)),
        ]);
    }
    choose(&ui, &saved, "Edit Data", cx);
    wait_for_label(&ui, "rows-summary", "3 rows", cx);

    // What was typed counts.
    click_cell(&ui, 0, 1, cx);
    replace(&ui, "changed", cx);
    shift_click_cell(&ui, 1, 2, cx);
    assert!(!ui.has("cell-input", cx));
    press(&ui, "secondary-c", cx);
    assert_copied(&ui, "1\tchanged\t5\n2\t\t6", cx);
    wait_for_label(&ui, "rows-summary", "3 rows, 1 row not saved", cx);

    // Upwards, with the menu, and over a cell that cannot be edited.
    click_cell(&ui, 2, 1, cx);
    shift_click_cell(&ui, 1, 0, cx);
    right_click(&ui, "third", cx);
    choose_item(&ui, "Copy", cx);
    assert_copied(&ui, "2\t\t6\n3\tthird\t7", cx);

    // The number of a row selects it.
    ui.click(("row-number", 2usize), cx);
    press(&ui, "secondary-c", cx);
    assert_copied(&ui, "3\tthird\t7", cx);

    // Editing works as before, and Shift+Tab goes to the cell before.
    click_cell(&ui, 1, 2, cx);
    assert!(ui.has("cell-input", cx));
    ui.hold(gpui_kit::Modifiers::shift(), cx);
    press(&ui, "shift-tab", cx);
    ui.hold(gpui_kit::Modifiers::none(), cx);
    replace(&ui, "second", cx);
    press(&ui, "enter", cx);
    let shown = labels(&ui, Role::GridCell, cx);
    assert!(shown.contains(&"second".to_owned()), "{shown:?}");
    press(&ui, "secondary-c", cx);
    assert_copied(&ui, "second", cx);
}

#[gpui_kit::test]
fn rows_with_a_value_that_was_cut_are_not_copied(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup_table(cx);
    if let Some(rows) = &mut setup.driver.state().rows {
        rows.rows[0][1] = Some(Value::Cut {
            start: Box::new(Value::Text("start".into())),
            size: 1 << 30,
        });
    }
    choose(&ui, &saved, "Edit Data", cx);
    wait_for_label(&ui, "rows-summary", "2 rows", cx);
    click_cell(&ui, 1, 0, cx);
    shift_click_cell(&ui, 0, 0, cx);
    press(&ui, "secondary-c", cx);
    ui.answer("OK", cx);
    assert!(cx.read_from_clipboard().is_none());
}

#[gpui_kit::test]
fn the_menu_of_a_cell_changes_it(cx: &mut TestAppContext) {
    let (_setup, ui, _) = open_editor(cx);
    right_click(&ui, "first", cx);
    choose_item(&ui, "Set to NULL", cx);
    wait_for_label(&ui, "rows-summary", "2 rows, 1 row not saved", cx);
}

fn delete_second() -> RowChange {
    RowChange::Delete {
        key: vec![("id".into(), Value::Int(2))],
        before: vec![
            ("note".into(), Value::Null),
            ("amount".into(), Value::Int(6)),
        ],
    }
}

#[gpui_kit::test]
fn a_row_is_deleted_after_a_question(cx: &mut TestAppContext) {
    let (setup, ui, _) = open_editor(cx);
    // Another row has a change that is not saved.
    click_cell(&ui, 0, 1, cx);
    replace(&ui, "changed", cx);
    press(&ui, "enter", cx);

    right_click(&ui, "6", cx);
    choose_item(&ui, "Delete Row…", cx);
    let (title, _) = ui.question(cx).expect("a question");
    assert_eq!(title, "Delete 1 row from “orders”?");
    // Enter on the question keeps the row.
    press(&ui, "enter", cx);
    ui.wait(cx);
    assert_eq!(ui.question(cx), None);
    assert!(setup.driver.state().saves.is_empty());

    right_click(&ui, "6", cx);
    choose_item(&ui, "Delete Row…", cx);
    ui.answer("Delete", cx);
    ui.wait_until("the rows again", cx, |_| {
        asked(&setup, "rows dbo.orders 200") == 2
    });
    assert_eq!(setup.driver.state().saves[0].changes, [delete_second()]);
    // The change to the other row is still there.
    wait_for_label(&ui, "rows-summary", "2 rows, 1 row not saved", cx);
}

#[gpui_kit::test]
fn selected_rows_are_deleted_together(cx: &mut TestAppContext) {
    let (setup, ui, _) = open_editor(cx);
    assert!(!ui.has("delete-selected", cx));
    ui.click(("row-number", 0usize), cx);
    let number = ui.with(cx, |window, _| {
        window.find(("row-number", 1usize)).bounds().center()
    });
    ui.shift_click_at(number, cx);
    setup.driver.state().save_ends = Some(Saved {
        count: 0,
        error: Some(DriverError::new(ErrorKind::Server, "Still needed.")),
    });
    ui.click("delete-selected", cx);
    let (title, _) = ui.question(cx).expect("a question");
    assert_eq!(title, "Delete 2 rows from “orders”?");
    ui.answer("Delete", cx);
    wait_for_label(&ui, "table-notice", "Not deleted", cx);
    assert_eq!(setup.driver.state().saves[0].changes.len(), 2);
    assert_eq!(asked(&setup, "rows dbo.orders 200"), 1);
    assert_eq!(ui.label("rows-summary", cx).as_deref(), Some("2 rows"));
}

#[gpui_kit::test]
fn a_new_row_goes_without_a_question(cx: &mut TestAppContext) {
    let (setup, ui, _) = open_editor(cx);
    ui.click("add-row", cx);
    replace(&ui, "new", cx);
    press(&ui, "enter", cx);
    right_click(&ui, "new", cx);
    choose_item(&ui, "Remove New Row", cx);
    assert_eq!(ui.question(cx), None);
    assert!(!ui.has("save-changes", cx));
    assert!(setup.driver.state().saves.is_empty());
}
