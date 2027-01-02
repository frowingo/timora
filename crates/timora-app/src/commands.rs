//! Application-wide shortcuts and the menu bar.

use gpui_kit::{App, KeyBinding, Menu, MenuItem, actions, component::input::ShowCompletions};

use crate::{
    connections::AddConnection,
    explorer,
    files::{self, OpenFolder},
    query::{
        self, CancelQuery, CloseQuery, CopyResult, CopyWithNames, NewQuery, OpenCellJson, OpenFile,
        RunQuery, SaveQuery, SaveQueryAs,
    },
    theme::{
        self, AppTheme, Appearance, UseDarkAppearance, UseLightAppearance, UseMonarch, UseMorpho,
        UseSystemAppearance,
    },
    workspace::{
        self, OpenSettings, Search, ShowConnections, ShowFiles, ShowHistory, ToggleResults,
        ToggleSidebar,
    },
};

actions!(timora, [Quit]);

/// A shortcut using Command on macOS and Control elsewhere.
///
/// `KeyBinding::new` panics on GPUI's own `secondary-` prefix, which only
/// `KeyBinding::load` understands.
macro_rules! shortcut {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

/// Binds shortcuts and builds the menu bar.
///
/// The menu copies its shortcuts from the keymap when it is built, so the
/// bindings must come first.
pub fn init(cx: &mut App) {
    explorer::init(cx);
    files::init(cx);
    query::init(cx);
    cx.bind_keys([
        KeyBinding::new(shortcut!("q"), Quit, None),
        KeyBinding::new(shortcut!("t"), NewQuery, None),
        KeyBinding::new(shortcut!("p"), Search, None),
        KeyBinding::new(shortcut!(","), OpenSettings, None),
        KeyBinding::new(shortcut!("shift-n"), AddConnection, None),
        KeyBinding::new(shortcut!("w"), CloseQuery, None),
        KeyBinding::new(shortcut!("o"), OpenFile, None),
        KeyBinding::new(shortcut!("s"), SaveQuery, None),
        KeyBinding::new(shortcut!("shift-s"), SaveQueryAs, None),
        // `None` beats every context, and in the explorer F5 refreshes.
        KeyBinding::new(
            "ctrl-space",
            ShowCompletions,
            Some("Input && mode == editor"),
        ),
        KeyBinding::new("f5", RunQuery, Some(workspace::KEY_CONTEXT)),
        KeyBinding::new(shortcut!("enter"), RunQuery, None),
        KeyBinding::new(shortcut!("."), CancelQuery, None),
        // The kit's name for its table.
        KeyBinding::new(shortcut!("c"), CopyResult, Some("DataTable")),
        KeyBinding::new(shortcut!("shift-c"), CopyWithNames, Some("DataTable")),
        KeyBinding::new("enter", OpenCellJson, Some("DataTable")),
    ]);
    // Deferred, because the window that got the shortcut is still busy with it.
    cx.on_action(|_: &Quit, cx| cx.defer(workspace::quit));
    set_menus(cx);
}

/// Builds the menu bar. The theme in use has a mark, so this has to run again
/// after another one was chosen.
pub fn set_menus(cx: &mut App) {
    let (chosen, appearance) = (theme::chosen(cx), theme::appearance(cx));
    cx.set_menus(vec![
        Menu::new("Timora").items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit Timora", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Query", NewQuery),
            MenuItem::action("Open…", OpenFile),
            MenuItem::action("Open Folder…", OpenFolder),
            MenuItem::separator(),
            MenuItem::action("Save", SaveQuery),
            MenuItem::action("Save As…", SaveQueryAs),
            MenuItem::separator(),
            MenuItem::action("Close Query", CloseQuery),
            MenuItem::separator(),
            MenuItem::action("Add Connection…", AddConnection),
        ]),
        Menu::new("Query").items([
            MenuItem::action("Run Query", RunQuery),
            MenuItem::action("Cancel Query", CancelQuery),
        ]),
        Menu::new("View").items([
            MenuItem::action("Search Tables and Commands…", Search),
            MenuItem::separator(),
            MenuItem::action("Connections", ShowConnections),
            MenuItem::action("Files", ShowFiles),
            MenuItem::action("History", ShowHistory),
            MenuItem::separator(),
            MenuItem::action("Show or Hide Sidebar", ToggleSidebar),
            MenuItem::action("Show or Hide Results", ToggleResults),
            MenuItem::separator(),
            MenuItem::submenu(Menu::new("Theme").items([
                MenuItem::action("Morpho", UseMorpho).checked(chosen == AppTheme::Morpho),
                MenuItem::action("Monarch", UseMonarch).checked(chosen == AppTheme::Monarch),
            ])),
            MenuItem::submenu(
                Menu::new("Appearance").items([
                    MenuItem::action("Same as System", UseSystemAppearance)
                        .checked(appearance == Appearance::System),
                    MenuItem::action("Light", UseLightAppearance)
                        .checked(appearance == Appearance::Light),
                    MenuItem::action("Dark", UseDarkAppearance)
                        .checked(appearance == Appearance::Dark),
                ]),
            ),
        ]),
    ]);
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        AppContext as _, TestAppContext, base::Root, px, size, test::TestWindowExt as _,
    };

    use crate::{query::TabFolder, testing::Setup, workspace::Workspace};

    #[gpui_kit::test]
    fn shortcuts_open_and_close_queries(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::init(cx);
        });
        let connections = Setup::new().connections(cx);
        let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
            let workspace =
                cx.new(|cx| Workspace::new(connections, TabFolder::open(None), None, window, cx));
            Root::new(workspace, window, cx)
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.press(shortcut!("t"), cx);
            assert!(window.try_find(("close-query", 2usize)).is_none());

            window.press(shortcut!("t"), cx);
            assert!(window.try_find(("close-query", 2usize)).is_some());

            window.press(shortcut!("w"), cx);
            assert!(window.try_find(("close-query", 2usize)).is_none());
            assert!(window.try_find(("close-query", 1usize)).is_some());
        })
        .expect("the window is open");
    }
}
