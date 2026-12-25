use std::fs;

use gpui_kit::{Role, TestAppContext, test::TestQueryExt as _};

use super::*;
use crate::testing::{Setup, Ui};

#[test]
fn numbers_in_names_are_in_order() {
    let mut names = vec![
        "10.sql", "b", "2.sql", "a10b1", "a2", "02.sql", "a10", "", "ş",
    ];
    names.sort_by(|one, other| by_name(one, other));
    let expected = [
        "", "02.sql", "2.sql", "10.sql", "a2", "a10", "a10b1", "b", "ş",
    ];
    assert_eq!(names, expected);
}

#[test]
fn removing_a_folder_keeps_what_others_show() {
    let mut all = Folders::default();
    for folder in ["/a", "/a/b", "/a"] {
        all.add(Path::new(folder));
    }
    all.expand(Path::new("/a/c"), true);
    assert_eq!(all.folders, [Path::new("/a"), Path::new("/a/b")]);
    all.remove(Path::new("/a"));
    assert_eq!(all.folders, [Path::new("/a/b")]);
    let expanded: Vec<_> = all.expanded.iter().collect();
    assert_eq!(expanded, [Path::new("/a/b")]);
}

#[test]
fn a_huge_folder_is_cut() {
    let folder = tempfile::tempdir().unwrap();
    for number in 0..LIMIT + 3 {
        fs::write(folder.path().join(number.to_string()), "").unwrap();
    }
    let contents = read_folder(folder.path()).unwrap();
    assert_eq!((contents.items.len(), contents.left_out), (LIMIT, 3));
    assert_eq!(contents.items[LIMIT - 1].path, folder.path().join("4999"));
}

fn open_folder(ui: &Ui, folder: &Path, cx: &mut TestAppContext) {
    ui.command(OpenFolder, cx);
    let chosen = vec![folder.to_owned()];
    cx.simulate_path_prompt_response(|_| Some(chosen));
    cx.run_until_parked();
}

fn tabs(ui: &Ui, cx: &mut TestAppContext) -> Vec<String> {
    ui.with(cx, |window, _| {
        let tabs = window.find_all_by_role(Role::Tab);
        let titles = tabs.iter().filter_map(|tab| tab.label());
        let titles = titles.filter(|title| !["Results", "Messages"].contains(title));
        titles.map(str::to_owned).collect()
    })
}

#[gpui_kit::test]
fn folders_stay_until_they_are_closed(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let folder = setup.folder.path().join("work");
    fs::create_dir_all(folder.join("reports/old")).unwrap();
    fs::create_dir(folder.join(".git")).unwrap();
    for name in ["b.sql", "A.json", "reports/may.txt", ".hidden"] {
        fs::write(folder.join(name), "[1]").unwrap();
    }

    let ui = setup.open(cx);
    ui.click("show-files", cx);
    assert!(ui.has("add-first-folder", cx));
    open_folder(&ui, &folder, cx);
    ui.wait_for_rows(&["work", "reports", ".hidden", "A.json", "b.sql"], cx);
    ui.click_row("reports", cx);
    ui.wait_for_rows(
        &[
            "work", "reports", "old", "may.txt", ".hidden", "A.json", "b.sql",
        ],
        cx,
    );
    ui.click_row("old", cx);
    let all = [
        "work", "reports", "old", "Empty", "may.txt", ".hidden", "A.json", "b.sql",
    ];
    ui.wait_for_rows(&all, cx);

    // A click opens a file, and a second one goes to its tab.
    ui.click_row("A.json", cx);
    ui.click_row("may.txt", cx);
    ui.click_row("A.json", cx);
    assert_eq!(tabs(&ui, cx), ["A.json", "may.txt"]);
    // So does Enter.
    ui.command(crate::workspace::ShowFiles, cx);
    ui.with(cx, |window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.press("down", cx);
        window.press("enter", cx);
    });
    cx.run_until_parked();
    assert_eq!(tabs(&ui, cx), ["A.json", "may.txt", "b.sql"]);
    ui.quit(cx);

    // Everything is there again. What changed meanwhile is, too.
    fs::remove_file(folder.join("b.sql")).unwrap();
    fs::write(folder.join("reports/old/2024.sql"), "").unwrap();
    let ui = setup.open(cx);
    ui.click("show-files", cx);
    let all = [
        "work", "reports", "old", "2024.sql", "may.txt", ".hidden", "A.json",
    ];
    ui.wait_for_rows(&all, cx);
    ui.click_row("reports", cx);
    ui.wait_for_rows(&["work", "reports", ".hidden", "A.json"], cx);

    fs::write(folder.join("new"), "").unwrap();
    ui.click("refresh-files", cx);
    ui.wait_for_rows(&["work", "reports", ".hidden", "A.json", "new"], cx);

    // Closing one only takes it out of the list.
    ui.click(SharedString::from("remove-folder-work"), cx);
    assert!(ui.has("add-first-folder", cx));
    assert!(folder.join("A.json").exists());
    ui.quit(cx);
    let ui = setup.open(cx);
    ui.click("show-files", cx);
    assert!(ui.has("add-first-folder", cx));
}

#[gpui_kit::test]
fn a_folder_that_is_gone_says_so(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let folder = setup.folder.path().join("work");
    fs::create_dir(&folder).unwrap();
    let ui = setup.open(cx);
    open_folder(&ui, &folder, cx);
    ui.wait_for_rows(&["work", "Empty"], cx);
    fs::remove_dir(&folder).unwrap();
    ui.click("refresh-files", cx);
    cx.run_until_parked();
    let rows = ui.rows(cx);
    assert!(rows[1].contains("No such file"), "{rows:?}");
}
