//! Tabs across restarts, their files and their kinds.

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use super::*;
use crate::commands::Quit;

pub fn text(ui: &Ui, cx: &mut TestAppContext) -> String {
    ui.with(cx, |window, _| {
        let editor = window.find_all_by_role(Role::MultilineTextInput);
        editor[0].value().unwrap_or_default().to_owned()
    })
}

/// The titles of all tabs, with the mark for changes.
pub fn titles(ui: &Ui, cx: &mut TestAppContext) -> Vec<String> {
    ui.with(cx, |window, _| {
        let tabs = window.find_all_by_role(Role::Tab);
        let titles = tabs.iter().filter_map(|tab| tab.label());
        let titles = titles.filter(|title| !["Results", "Messages"].contains(title));
        titles.map(str::to_owned).collect()
    })
}

pub fn kind(ui: &Ui, cx: &mut TestAppContext) -> String {
    let label = ui.label("choose-kind", cx).unwrap();
    label.trim_start_matches("Type: ").to_owned()
}

fn can_run(ui: &Ui, cx: &mut TestAppContext) -> bool {
    ui.has("run-query", cx)
}

/// Opens files as with the menu and the dialog of the system.
fn open_files(ui: &Ui, paths: &[&Path], cx: &mut TestAppContext) {
    ui.command(OpenFile, cx);
    let paths = paths.iter().map(|path| path.to_path_buf()).collect();
    cx.simulate_path_prompt_response(|_| Some(paths));
    cx.run_until_parked();
}

fn save(ui: &Ui, cx: &mut TestAppContext) {
    ui.with(cx, |window, cx| window.press("secondary-s", cx));
}

fn type_more(ui: &Ui, text: &str, cx: &mut TestAppContext) {
    ui.with(cx, |window, cx| {
        let editor = window.find_all_by_role(Role::MultilineTextInput);
        click_at(editor[0].bounds().center(), window, cx);
        window.press("secondary-end", cx);
        window.input(text, cx);
    });
}

fn undo(ui: &Ui, cx: &mut TestAppContext) {
    ui.with(cx, |window, cx| window.press("secondary-z", cx));
}

#[gpui_kit::test]
fn tabs_come_back_after_quitting(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    ui.pick("choose-database", "shop", cx);
    ui.wait_until("the change", cx, |window| {
        let database = window.find("choose-database");
        database.label() == Some("Database: shop")
    });
    write(&ui, "SELECT 'ş'", cx);
    for text in ["closed", "last"] {
        ui.click("new-query", cx);
        write(&ui, text, cx);
    }
    ui.click(("close-query", 2usize), cx);
    ui.answer("Don’t Save", cx);
    ui.with(cx, |window, cx| {
        let tabs = window.find_all_by_role(Role::Tab);
        click_at(tabs[0].bounds().center(), window, cx);
    });
    let reads = setup.passwords.reads.get();

    // Neither text nor a query that runs is a reason to ask.
    setup.driver.state().held.insert("wait a".into());
    run(&ui, "wait a", cx);
    wait_until_asked(&setup, &ui, "wait a", cx);
    ui.with(cx, |window, cx| window.press("secondary-q", cx));
    assert!(!ui.window_is_open(cx));
    cx.update(|_| ());
    let started = Instant::now();
    while setup.driver.sessions.load(Ordering::SeqCst) > 0 {
        assert!(started.elapsed().as_secs() < 20, "the session stays open");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(setup.driver.state().cancelled.contains(&"wait a".into()));

    let ui = setup.open(cx);
    assert_eq!(titles(&ui, cx), ["Query 1", "Query 3"]);
    assert_eq!(text(&ui, cx), "wait a", "the active one");
    let label = |id, cx: &mut TestAppContext| ui.label(id, cx).unwrap();
    assert_eq!(label("choose-connection", cx), "Connection: server");
    assert_eq!(label("choose-database", cx), "Database: shop");
    assert!(!ui.has("query-notice", cx) && !ui.has("kept-tabs-notice", cx));
    // It did not connect or ask for a password.
    assert!(setup.driver.sessions.load(Ordering::SeqCst) == 0);
    assert_eq!(setup.passwords.reads.get(), reads);

    run(&ui, "print a", cx);
    wait_for_status(&ui, "Completed · ", cx);
    ui.click("new-query", cx);
    assert_eq!(titles(&ui, cx), ["Query 1", "Query 3", "Query 2"]);
}

#[gpui_kit::test]
fn every_way_of_quitting_keeps_the_tabs(cx: &mut TestAppContext) {
    let (setup, mut ui, _) = setup(cx);
    for way in 0..3 {
        let written = format!("SELECT {way}");
        write(&ui, &written, cx);
        match way {
            0 => ui.quit(cx),
            1 => ui.with(cx, |window, cx| window.press("secondary-q", cx)),
            _ => ui.command(Quit, cx),
        }
        assert!(!ui.window_is_open(cx));
        ui = setup.open(cx);
        assert_eq!(text(&ui, cx), written);
        assert_eq!(titles(&ui, cx), ["Query 1"]);
    }
}

#[gpui_kit::test]
fn tabs_come_back_after_a_crash(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    let long = "SELECT 'a line of a long script' -- ş\r\n".repeat(50_000);
    // Typing it would take minutes.
    write(&ui, "", cx);
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(long.clone()));
    ui.with(cx, |window, cx| window.press("secondary-v", cx));
    ui.wait(cx);
    ui.crash(cx);
    let ui = setup.open(cx);
    // The window does not tell the whole value of such a long text.
    ui.quit(cx);
    let (_, restored) = TabFolder::open(Some(setup.tabs()));
    assert!(restored.tabs.tabs[0].text == long.as_str());
    let ui = setup.open(cx);

    // Text typed at the very end is lost, but nothing older.
    write(&ui, "SELECT 1", cx);
    ui.wait(cx);
    type_more(&ui, "2", cx);
    ui.crash(cx);
    let ui = setup.open(cx);
    assert_eq!(text(&ui, cx), "SELECT 1");
}

#[gpui_kit::test]
fn a_tab_whose_connection_is_gone_keeps_its_text(cx: &mut TestAppContext) {
    let (setup, ui, saved) = setup(cx);
    write(&ui, "SELECT 1", cx);
    ui.quit(cx);
    ConnectionFile::at(setup.file()).change(Vec::clear).unwrap();
    let ui = setup.open(cx);
    let choice = ui.label("choose-connection", cx);
    assert_eq!(choice.as_deref(), Some("Connection: Choose connection"));
    let notice = ui.label("query-notice", cx);
    assert_eq!(notice.as_deref(), Some("The connection was deleted."));
    assert_eq!(text(&ui, cx), "SELECT 1");
    ui.quit(cx);

    // One that was changed is followed.
    let moved = SavedConnection {
        name: "moved".into(),
        host: "other".into(),
        ..saved
    };
    let file = ConnectionFile::at(setup.file());
    file.change(|list| list.push(moved.clone())).unwrap();
    let ui = setup.open(cx);
    ui.pick("choose-connection", "moved", cx);
    ui.quit(cx);
    file.replace(SavedConnection {
        name: "again".into(),
        ..moved
    })
    .unwrap();
    let ui = setup.open(cx);
    let choice = ui.label("choose-connection", cx);
    assert_eq!(choice.as_deref(), Some("Connection: again"));
}

#[gpui_kit::test]
fn a_damaged_list_of_tabs_is_reported(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    write(&ui, "SELECT 1", cx);
    ui.quit(cx);
    for folder in fs::read_dir(setup.tabs()).unwrap() {
        let list = folder.unwrap().path().join("window.json");
        if list.exists() {
            fs::write(list, "damaged").unwrap();
        }
    }
    let ui = setup.open(cx);
    assert_eq!(text(&ui, cx), "SELECT 1");
    let notice = ui.label("kept-tabs-notice", cx).unwrap();
    assert!(notice.contains("window.damaged.json"), "{notice}");
}

#[gpui_kit::test]
fn quitting_asks_only_if_the_tabs_could_not_be_kept(cx: &mut TestAppContext) {
    let setup = Setup::new();
    // A file where the folder should be.
    fs::write(setup.tabs(), "").unwrap();
    let ui = setup.open(cx);
    ui.click("start-query", cx);
    write(&ui, "SELECT 1", cx);
    ui.wait(cx);
    assert!(ui.has("kept-tabs-notice", cx));

    ui.close_window(cx);
    let (title, _) = ui.question(cx).expect("a question");
    assert_eq!(title, "Quit and lose the open tabs?");
    ui.escape(cx);
    assert!(ui.window_is_open(cx));

    // It is tried again.
    fs::remove_file(setup.tabs()).unwrap();
    ui.quit(cx);
    let ui = setup.open(cx);
    assert_eq!(text(&ui, cx), "SELECT 1");
    assert!(!ui.has("kept-tabs-notice", cx));
}

#[gpui_kit::test]
fn a_query_is_saved_to_a_file(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    let path = setup.folder.path().join("a.sql");
    write(&ui, "SELECT 1\r\n", cx);

    save(&ui, cx);
    choose_path(&ui, None, cx);
    cx.run_until_parked();
    assert_eq!(titles(&ui, cx), ["Query 1"], "a cancelled dialog");

    save(&ui, cx);
    cx.simulate_new_path_selection(|_| Some(path.clone()));
    cx.run_until_parked();
    assert_eq!(titles(&ui, cx), ["a.sql"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), "SELECT 1\r\n");

    // Only saving writes the file, and it does not ask again.
    type_more(&ui, "GO", cx);
    ui.wait(cx);
    assert_eq!(titles(&ui, cx), ["a.sql, unsaved"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), "SELECT 1\r\n");
    save(&ui, cx);
    assert!(!cx.did_prompt_for_new_path());
    assert_eq!(titles(&ui, cx), ["a.sql"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), "SELECT 1\r\nGO");

    // Going back to what is in the file is not a change.
    type_more(&ui, "x", cx);
    assert_eq!(titles(&ui, cx), ["a.sql, unsaved"]);
    undo(&ui, cx);
    assert_eq!(titles(&ui, cx), ["a.sql"]);

    let other = setup.folder.path().join("b.sql");
    ui.with(cx, |window, cx| window.press("secondary-shift-s", cx));
    choose_path(&ui, Some(other.clone()), cx);
    cx.run_until_parked();
    assert_eq!(titles(&ui, cx), ["b.sql"]);
    assert!(path.exists() && other.exists());
}

#[gpui_kit::test]
fn a_file_that_cannot_be_written_is_an_error(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    write(&ui, "SELECT 1", cx);
    let missing = setup.folder.path().join("missing").join("a.sql");
    ui.click(("close-query", 1usize), cx);
    ui.answer("Save", cx);
    choose_path(&ui, Some(missing), cx);
    cx.run_until_parked();
    let notice = ui.label("query-notice", cx);
    assert_eq!(notice.as_deref(), Some("Couldn’t save"));
    assert_eq!(titles(&ui, cx), ["Query 1"], "the tab stays open");
    assert_eq!(text(&ui, cx), "SELECT 1");
}

#[gpui_kit::test]
fn a_file_changed_by_others_is_not_overwritten_silently(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    let path = setup.folder.path().join("a.sql");
    fs::write(&path, "SELECT 1").unwrap();
    open_files(&ui, &[&path], cx);
    type_more(&ui, "2", cx);

    fs::write(&path, "changed by another").unwrap();
    save(&ui, cx);
    let (title, _) = ui.question(cx).expect("a question");
    assert_eq!(title, "Overwrite “a.sql”?");
    ui.escape(cx);
    assert_eq!(fs::read_to_string(&path).unwrap(), "changed by another");
    assert_eq!(titles(&ui, cx), ["a.sql, unsaved"]);
    save(&ui, cx);
    ui.answer("Overwrite", cx);
    assert_eq!(fs::read_to_string(&path).unwrap(), "SELECT 12");

    fs::remove_file(&path).unwrap();
    type_more(&ui, "3", cx);
    save(&ui, cx);
    let (title, _) = ui.question(cx).expect("a question");
    assert_eq!(title, "Save “a.sql” again?");
    ui.answer("Save", cx);
    assert_eq!(fs::read_to_string(&path).unwrap(), "SELECT 123");
}

#[gpui_kit::test]
fn closing_a_file_asks_only_if_it_has_changes(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    let path = setup.folder.path().join("a.sql");
    fs::write(&path, "SELECT 1").unwrap();
    open_files(&ui, &[&path], cx);
    let close = |cx: &mut TestAppContext| {
        ui.with(cx, |window, cx| window.press("secondary-w", cx));
    };
    close(cx);
    assert_eq!(ui.question(cx), None);
    assert!(!titles(&ui, cx).contains(&"a.sql".to_owned()));

    open_files(&ui, &[&path], cx);
    type_more(&ui, "2", cx);
    close(cx);
    let (title, _) = ui.question(cx).expect("a question");
    assert_eq!(title, "Save “a.sql” before closing?");
    ui.answer("Cancel", cx);
    assert_eq!(titles(&ui, cx), ["a.sql, unsaved"]);
    close(cx);
    ui.answer("Save", cx);
    assert!(!titles(&ui, cx).contains(&"a.sql".to_owned()));
    assert_eq!(fs::read_to_string(&path).unwrap(), "SELECT 12");

    // Also a new one can be saved from the question.
    ui.click("start-query", cx);
    write(&ui, "SELECT 3", cx);
    close(cx);
    ui.with(cx, |window, cx| window.press("enter", cx));
    let new = setup.folder.path().join("new.sql");
    choose_path(&ui, Some(new.clone()), cx);
    cx.run_until_parked();
    assert_eq!(fs::read_to_string(&new).unwrap(), "SELECT 3");
    assert!(ui.has("start", cx));
}

#[gpui_kit::test]
fn unsaved_changes_to_a_file_come_back(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    let path = setup.folder.path().join("a.sql");
    let clean = setup.folder.path().join("clean.json");
    fs::write(&path, "SELECT 1").unwrap();
    fs::write(&clean, "[1]").unwrap();
    open_files(&ui, &[&clean, &path], cx);
    type_more(&ui, "2", cx);
    ui.quit(cx);

    let ui = setup.open(cx);
    assert_eq!(titles(&ui, cx), ["clean.json", "a.sql, unsaved"]);
    assert_eq!(text(&ui, cx), "SELECT 12");
    assert_eq!(fs::read_to_string(&path).unwrap(), "SELECT 1");
    save(&ui, cx);
    assert_eq!(ui.question(cx), None);
    assert_eq!(fs::read_to_string(&path).unwrap(), "SELECT 12");
    ui.with(cx, |window, cx| window.press("secondary-w", cx));
    assert_eq!(kind(&ui, cx), "JSON");
    ui.with(cx, |window, cx| window.press("secondary-w", cx));
    assert_eq!(ui.question(cx), None, "nothing changed in either");
}

#[gpui_kit::test]
fn files_open_in_tabs_of_their_kind(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    let file = |name: &str, contents: &[u8]| {
        let path = setup.folder.path().join(name);
        fs::write(&path, contents).unwrap();
        path
    };
    let json = file("a.json", "{\"ş\":1.10,\"a\":[]}".as_bytes());
    let sql = file("a.sql", b"SELECT 1");
    let csv = file("a.csv", b"SELECT,b\n1,2");
    let binary = file("a.txt", b"a\0b");

    open_files(&ui, &[&json, &sql, &csv, &binary], cx);
    ui.wait_until("what it is", cx, |window| {
        let view = window.find("file-view");
        view.label()
            .is_some_and(|label| label.contains("neither text nor a picture"))
    });
    ui.with(cx, |window, cx| window.press("secondary-w", cx));
    // The empty tab made room.
    assert_eq!(titles(&ui, cx), ["a.json", "a.sql", "a.csv"]);
    assert_eq!(kind(&ui, cx), "Plain Text");
    assert!(!can_run(&ui, cx));

    // Opening it again shows its tab.
    open_files(&ui, &[&json], cx);
    assert_eq!(titles(&ui, cx).len(), 3);
    assert_eq!(kind(&ui, cx), "JSON");
    assert_eq!(text(&ui, cx), "{\n  \"ş\": 1.10,\n  \"a\": []\n}");
    ui.with(cx, |window, cx| window.press("f5", cx));
    assert!(
        ui.label("query-notice", cx)
            .unwrap()
            .starts_with("Only a query")
    );

    // Formatting is not a change, and only saving writes it.
    ui.with(cx, |window, cx| window.press("secondary-w", cx));
    assert_eq!(ui.question(cx), None);
    assert_eq!(titles(&ui, cx), ["a.sql", "a.csv"]);
    let on_disk = fs::read_to_string(&json).unwrap();
    assert_eq!(on_disk, "{\"ş\":1.10,\"a\":[]}");
}

#[gpui_kit::test]
fn invalid_json_is_shown_as_it_is(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    let path = setup.folder.path().join("a.json");
    fs::write(&path, "{\"a\": 1,}").unwrap();
    open_files(&ui, &[&path], cx);
    assert_eq!(text(&ui, cx), "{\"a\": 1,}");
    assert_eq!(kind(&ui, cx), "JSON");
    let notice = ui.label("query-notice", cx);
    assert_eq!(notice.as_deref(), Some("This is not valid JSON"));
}

#[gpui_kit::test]
fn a_new_tab_finds_out_what_it_is(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    assert_eq!(kind(&ui, cx), "SQL");
    let expect = |text: &str, expected: &str, cx: &mut TestAppContext| {
        write(&ui, text, cx);
        ui.wait(cx);
        assert_eq!(kind(&ui, cx), expected, "{text}");
        assert_eq!(can_run(&ui, cx), expected == "SQL");
    };
    expect("{\"a\": 1}", "JSON", cx);
    expect("{\"a\": 1, ", "JSON", cx);
    expect("SELECT 1", "SQL", cx);
    expect("buraya rastgele yazılar yazdım", "Plain Text", cx);
    expect("SELECT", "SQL", cx);
    expect("[1, 2]", "JSON", cx);

    save(&ui, cx);
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();

    // Emptying it starts over.
    ui.with(cx, |window, cx| {
        window.press("secondary-a", cx);
        window.press("backspace", cx);
    });
    assert_eq!(kind(&ui, cx), "SQL");

    // A query that ran stays one, however it looks.
    ui.pick("choose-connection", "server", cx);
    run(&ui, "print a b c d", cx);
    wait_for_status(&ui, "Completed · ", cx);
    write(&ui, "one two three four", cx);
    ui.wait(cx);
    assert_eq!(kind(&ui, cx), "SQL");

    // So does a choice of the user, also after a restart.
    ui.pick("choose-kind", "Plain Text", cx);
    write(&ui, "SELECT 1", cx);
    ui.wait(cx);
    assert_eq!(kind(&ui, cx), "Plain Text");
    ui.quit(cx);
    let ui = setup.open(cx);
    assert_eq!(kind(&ui, cx), "Plain Text");
    type_more(&ui, " FROM a", cx);
    ui.wait(cx);
    assert_eq!(kind(&ui, cx), "Plain Text");
    ui.pick("choose-kind", "Detect from Content", cx);
    ui.wait(cx);
    assert_eq!(kind(&ui, cx), "SQL");
}

/// The entries of the menu of the editor. macOS shows a menu of the system, which
/// is not part of the window, so nothing is found there.
#[cfg(not(target_os = "macos"))]
fn menu_of_editor(ui: &Ui, cx: &mut TestAppContext) -> Vec<String> {
    ui.with(cx, |window, cx| {
        let editor = window.find_all_by_role(Role::MultilineTextInput);
        let center = editor[0].bounds().center();
        window.pointer_down(center, gpui_kit::MouseButton::Right, cx);
        window.pointer_up(center, gpui_kit::MouseButton::Right, cx);
    });
    ui.with(cx, |window, _| {
        let items = window.find_all_by_role(Role::MenuItem);
        let labels = items.iter().filter_map(|item| item.label());
        labels.map(str::to_owned).collect()
    })
}

#[cfg(not(target_os = "macos"))]
#[gpui_kit::test]
fn the_menu_of_the_editor_beautifies_json(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    let beautify = "Beautify JSON".to_owned();
    write(&ui, "SELECT 1", cx);
    let menu = menu_of_editor(&ui, cx);
    assert!(!menu.contains(&beautify));
    assert!(menu.contains(&"Beautify SQL".to_owned()));
    ui.escape(cx);
    write(&ui, "[1]", cx);
    assert!(menu_of_editor(&ui, cx).contains(&beautify));
    choose_item(&ui, &beautify, cx);
    cx.run_until_parked();
    assert_eq!(text(&ui, cx), "[\n  1\n]");
}

#[gpui_kit::test]
fn beautifying_json_keeps_its_data_and_can_be_undone(cx: &mut TestAppContext) {
    let (_setup, ui, _) = setup(cx);
    let pasted = "{\"b\":12345678901234567890,\"b\":\"ş\"}";
    write(&ui, pasted, cx);
    ui.command(Beautify, cx);
    cx.run_until_parked();
    let formatted = "{\n  \"b\": 12345678901234567890,\n  \"b\": \"ş\"\n}";
    assert_eq!(text(&ui, cx), formatted);
    undo(&ui, cx);
    assert_eq!(text(&ui, cx), pasted, "one step back");

    // Only the selection, here in a query.
    write(&ui, "SELECT 1\n  [1,2]", cx);
    ui.with(cx, |window, cx| {
        window.press("secondary-end", cx);
        for _ in 0.."[1,2]".len() {
            window.press("shift-left", cx);
        }
    });
    ui.command(Beautify, cx);
    cx.run_until_parked();
    let formatted = "SELECT 1\n  [\n    1,\n    2\n  ]";
    assert_eq!(text(&ui, cx), formatted);
    undo(&ui, cx);
    assert_eq!(text(&ui, cx), "SELECT 1\n  [1,2]");
}

/// Drops files on the window, as the system reports it.
fn drop_files(ui: &Ui, paths: &[&Path], cx: &mut TestAppContext) {
    use gpui_kit::{ExternalPaths, FileDropEvent, InputEvent as _};
    let paths: Vec<_> = paths.iter().map(|path| path.to_path_buf()).collect();
    let position = gpui_kit::point(gpui_kit::px(700.), gpui_kit::px(300.));
    ui.with(cx, |window, cx| {
        let entered = FileDropEvent::Entered {
            position,
            paths: ExternalPaths(paths.into()),
        };
        window.dispatch_event(entered.to_platform_input(), cx);
    });
    ui.with(cx, |window, cx| {
        window.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx);
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_new_tab_gets_the_lowest_number_of_its_kind(cx: &mut TestAppContext) {
    let (setup, ui, _) = setup(cx);
    ui.click("new-query", cx);
    ui.click("new-query", cx);
    assert_eq!(titles(&ui, cx), ["Query 1", "Query 2", "Query 3"]);
    ui.click(("close-query", 2usize), cx);
    ui.click("new-query", cx);
    // The others keep their names.
    assert_eq!(titles(&ui, cx), ["Query 1", "Query 3", "Query 2"]);

    write(&ui, "{\"a\": 1}", cx);
    ui.wait(cx);
    assert_eq!(titles(&ui, cx), ["Query 1", "Query 3", "JSON 1"]);
    ui.click("new-query", cx);
    write(&ui, "[1]", cx);
    ui.wait(cx);
    assert_eq!(titles(&ui, cx), ["Query 1", "Query 3", "JSON 1", "JSON 2"]);
    ui.quit(cx);

    let ui = setup.open(cx);
    assert_eq!(titles(&ui, cx), ["Query 1", "Query 3", "JSON 1", "JSON 2"]);
    for number in [1usize, 2] {
        ui.click(("close-query", number), cx);
    }
    for number in [3usize, 4] {
        ui.click(("close-query", number), cx);
        ui.answer("Don’t Save", cx);
    }
    assert!(titles(&ui, cx).is_empty());
    ui.quit(cx);
    let ui = setup.open(cx);
    ui.click("start-query", cx);
    assert_eq!(titles(&ui, cx), ["Query 1"]);
}

#[gpui_kit::test]
fn any_file_can_be_dropped_on_the_window(cx: &mut TestAppContext) {
    let setup = Setup::new();
    let ui = setup.open(cx);
    let file = |name: &str, bytes: &[u8]| {
        let path = setup.folder.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    let json = file("a.json", b"{\"a\":1}");
    let notes = file("notes", "ş".as_bytes());
    let picture = setup.folder.path().join("a.jpg");
    image::RgbImage::new(30, 20).save(&picture).unwrap();
    let other = file("a.zip", b"PK\x03\x04\0\0");
    let large = file("large.sql", &b"SELECT 1\n".repeat(1_300_000));

    // Also while the start screen is shown.
    drop_files(&ui, &[&json, &notes], cx);
    assert_eq!(titles(&ui, cx), ["a.json", "notes"]);
    assert_eq!(text(&ui, cx), "ş");

    let shown = |ui: &Ui, start: &str, cx: &mut TestAppContext| {
        ui.wait_until(start, cx, |window| {
            let view = window.find("file-view");
            view.label().is_some_and(|label| label.starts_with(start))
        });
    };
    drop_files(&ui, &[&picture], cx);
    shown(&ui, "Picture, 30 × 20 pixels, ", cx);
    drop_files(&ui, &[&other], cx);
    shown(&ui, "Timora can’t show this file. ", cx);
    drop_files(&ui, &[&large], cx);
    shown(&ui, "The first 10 MB of 11 MB.", cx);
    let names = ["a.json", "notes", "a.jpg", "a.zip", "large.sql"];
    assert_eq!(titles(&ui, cx), names);

    // What cannot be edited is never written, and nothing is asked.
    let before = fs::read(&large).unwrap();
    ui.with(cx, |window, cx| window.input("x", cx));
    save(&ui, cx);
    cx.run_until_parked();
    assert!(!cx.did_prompt_for_new_path());
    assert_eq!(titles(&ui, cx), names);
    assert_eq!(fs::read(&large).unwrap(), before);
    ui.quit(cx);

    let ui = setup.open(cx);
    assert_eq!(titles(&ui, cx), names);
    shown(&ui, "The first 10 MB of 11 MB.", cx);
    // One that is open already is not opened again.
    drop_files(&ui, &[&picture], cx);
    assert_eq!(titles(&ui, cx), names);
    shown(&ui, "Picture", cx);
    ui.with(cx, |window, cx| window.press("secondary-w", cx));
    assert_eq!(titles(&ui, cx), ["a.json", "notes", "a.zip", "large.sql"]);

    // Without `see_drags` nothing can be dropped after a key was pressed.
    drop_files(&ui, &[setup.folder.path()], cx);
    // A folder goes to the files in the sidebar.
    ui.wait_until("the folder", cx, |window| {
        let rows = window.find_all_by_role(Role::TreeItem);
        rows.iter().any(|row| row.label() == Some("a.json"))
    });
    assert_eq!(titles(&ui, cx).len(), 4);
}
