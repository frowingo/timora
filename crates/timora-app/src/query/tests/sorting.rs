//! Sorting a result by a click on the name of a column.

use super::*;

fn sort_by(ui: &Ui, column: usize, cx: &mut TestAppContext) {
    ui.click(("sort", column), cx);
    cx.run_until_parked();
    ui.with(cx, |_, _| {});
}

/// The cells of one column, from the top.
fn column(ui: &Ui, index: usize, columns: usize, cx: &mut TestAppContext) -> Vec<String> {
    let cells = cells(ui, cx);
    let cells = cells.into_iter().skip(index).step_by(columns);
    cells.collect()
}

#[gpui_kit::test]
fn a_click_on_a_column_sorts_what_is_loaded(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    let query = "columns id,name\nrow 10,b\nrow 9,NULL\nrow 100,a";
    run(&ui, query, cx);
    wait_for_status(&ui, "Completed · 3 rows · ", cx);
    sort_by(&ui, 0, cx);
    assert_eq!(column(&ui, 0, 2, cx), ["9", "10", "100"]);
    sort_by(&ui, 0, cx);
    assert_eq!(column(&ui, 0, 2, cx), ["100", "10", "9"]);
    sort_by(&ui, 1, cx);
    assert_eq!(column(&ui, 0, 2, cx), ["100", "10", "9"], "NULL is last");

    // What is copied and exported is what is shown.
    ui.click(("row-number", 0usize), cx);
    copy(&ui, cx);
    assert_copied(&ui, "100\ta", cx);
    let path = setup.folder.path().join("a.csv");
    ui.pick("export-result", "CSV…", cx);
    choose_path(&ui, Some(path.clone()), cx);
    let label = format!("Exported 3 rows to {}", path.display());
    wait_for_label(&ui, "export-notice", &label, cx);
    let bytes = std::fs::read_to_string(&path).unwrap();
    assert_eq!(bytes, "\u{feff}id,name\r\n100,a\r\n10,b\r\n9,\r\n");

    // After the second direction comes the order of the query.
    sort_by(&ui, 1, cx);
    sort_by(&ui, 1, cx);
    assert_eq!(column(&ui, 0, 2, cx), ["10", "9", "100"]);
    assert_eq!(queries(&setup), [query], "it ran once");
}

#[gpui_kit::test]
fn a_part_of_the_rows_says_that_it_is_one(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    run(&ui, "columns a\nrows 5000", cx);
    wait_for_status(&ui, "Completed · 1,000 rows · ", cx);
    sort_by(&ui, 0, cx);
    sort_by(&ui, 0, cx);
    assert_eq!(cells(&ui, cx)[0], "999");
    let limit = ui.label("result-limit", cx).unwrap();
    assert!(
        limit.contains("sorted by “a”, without those that are not loaded"),
        "{limit}"
    );
}

#[gpui_kit::test]
fn rows_that_still_arrive_are_not_sorted(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    setup.driver.state().held.insert("wait 1".into());
    run(&ui, "columns a\nrow 2\nrow 1\nwait 1\nrow 0", cx);
    wait_for_status(&ui, "Running · 2 rows · ", cx);
    sort_by(&ui, 0, cx);
    assert_eq!(cells(&ui, cx), ["2", "1"]);
    ui.click("cancel-query", cx);
    wait_for_status(&ui, "Cancelled · ", cx);
    sort_by(&ui, 0, cx);
    assert_eq!(cells(&ui, cx), ["1", "2"]);
}
