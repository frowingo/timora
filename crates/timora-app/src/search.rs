//! Finds tables and commands by name, from the title bar.
//!
//! It looks through what the sidebar has already loaded, so it asks no server.

use gpui_kit::{
    Action, App, AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Window,
    component::{
        ActiveTheme as _, IndexPath, Sizable as _, WindowExt as _,
        command::{Command, CommandGroup, CommandItem, CommandState},
        dialog::DialogEntrance,
        h_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::{
    connections::AddConnection,
    explorer::{Explorer, FoundTable},
    files::OpenFolder,
    icons, keys,
    query::{
        BeautifyJson, CancelQuery, CloseQuery, NewQuery, OpenFile, RunQuery, SaveQuery, SaveQueryAs,
    },
    theme::{UseDarkAppearance, UseLightAppearance, UseMonarch, UseMorpho, UseSystemAppearance},
    workspace::{
        OpenSettings, ShowConnections, ShowFiles, ShowHistory, ToggleResults, ToggleSidebar,
    },
};

/// The most tables shown at once. Typing more is faster than scrolling further.
const LIMIT: usize = 100;

/// What the user chose.
pub enum Found {
    Table(FoundTable),
    Command(Box<dyn Action>),
}

struct Entry<T> {
    /// In lower case.
    name: String,
    value: T,
}

pub struct Search {
    state: Entity<CommandState>,
    commands: Vec<Entry<(&'static str, Box<dyn Action>)>>,
    tables: Vec<Entry<FoundTable>>,
    /// The positions of those that match, the best ones first.
    shown_commands: Vec<usize>,
    shown_tables: Vec<usize>,
}

impl EventEmitter<Found> for Search {}

fn commands() -> Vec<(&'static str, Box<dyn Action>)> {
    vec![
        ("New Query", Box::new(NewQuery)),
        ("Open File…", Box::new(OpenFile)),
        ("Open Folder…", Box::new(OpenFolder)),
        ("Show Connections", Box::new(ShowConnections)),
        ("Show Files", Box::new(ShowFiles)),
        ("Show History", Box::new(ShowHistory)),
        ("Save", Box::new(SaveQuery)),
        ("Save As…", Box::new(SaveQueryAs)),
        ("Close Query", Box::new(CloseQuery)),
        ("Run Query", Box::new(RunQuery)),
        ("Cancel Query", Box::new(CancelQuery)),
        ("Beautify JSON", Box::new(BeautifyJson)),
        ("Add Connection…", Box::new(AddConnection)),
        ("Show or Hide Sidebar", Box::new(ToggleSidebar)),
        ("Show or Hide Results", Box::new(ToggleResults)),
        ("Use Theme Morpho", Box::new(UseMorpho)),
        ("Use Theme Monarch", Box::new(UseMonarch)),
        ("Use System Appearance", Box::new(UseSystemAppearance)),
        ("Use Light Appearance", Box::new(UseLightAppearance)),
        ("Use Dark Appearance", Box::new(UseDarkAppearance)),
        ("Settings…", Box::new(OpenSettings)),
    ]
}

/// The positions of the names that contain every word. Those that start with
/// the text come first, and the rest stay in order.
fn matching<T>(entries: &[Entry<T>], text: &str) -> Vec<usize> {
    let text = text.trim().to_lowercase();
    let words: Vec<_> = text.split_whitespace().collect();
    let found = entries.iter().enumerate().filter(|(_, entry)| {
        let name = &entry.name;
        words.iter().all(|word| name.contains(word))
    });
    let (mut first, rest): (Vec<_>, Vec<_>) =
        found.partition(|(_, entry)| entry.name.starts_with(&text));
    first.extend(rest);
    first.into_iter().map(|(index, _)| index).collect()
}

impl Search {
    /// Opens it above the window. The answer comes as an event.
    pub fn open(explorer: &Entity<Explorer>, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let tables = explorer.read(cx).tables(cx);
        let search = cx.new(|cx| Self::new(tables, window, cx));
        let shown = search.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(px(560.))
                .p_0()
                .margin_top(px(48.))
                .close_button(false)
                // So that the focus is back before the command runs.
                .entrance(DialogEntrance::None)
                .child(shown.clone())
        });
        search
    }

    fn new(tables: Vec<FoundTable>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let commands = commands().into_iter().map(|(name, action)| Entry {
            name: name.to_lowercase(),
            value: (name, action),
        });
        let tables = tables.into_iter().map(|table| Entry {
            name: table.name.to_lowercase(),
            value: table,
        });
        let mut search = Self {
            state: cx.new(|cx| CommandState::new(window, cx)),
            commands: commands.collect(),
            tables: tables.collect(),
            shown_commands: Vec::new(),
            shown_tables: Vec::new(),
        };
        search.find("", cx);
        search
    }

    fn find(&mut self, text: &str, cx: &mut Context<Self>) {
        self.shown_tables = matching(&self.tables, text);
        self.shown_tables.truncate(LIMIT);
        self.shown_commands = matching(&self.commands, text);
        cx.notify();
    }

    fn choose(&mut self, index: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        // A group without items is not there.
        let in_tables = index.section == 0 && !self.shown_tables.is_empty();
        let found = match in_tables {
            true => {
                let table = self.shown_tables.get(index.row);
                let table = table.and_then(|index| self.tables.get(*index));
                table.map(|entry| Found::Table(entry.value.clone()))
            }
            false => {
                let command = self.shown_commands.get(index.row);
                let command = command.and_then(|index| self.commands.get(*index));
                command.map(|entry| Found::Command(entry.value.1.boxed_clone()))
            }
        };
        if let Some(found) = found {
            window.close_dialog(cx);
            cx.emit(found);
        }
    }
}

impl Render for Search {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tables = self.shown_tables.iter().filter_map(|index| {
            let table = &self.tables.get(*index)?.value;
            let (name, place, folder) = (table.name.clone(), table.place(), table.folder);
            let label = SharedString::from(format!("{name}, {place}"));
            Some(CommandItem::new().label(label).child(move |_, cx| {
                let muted = cx.theme().muted_foreground;
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(icons::object(folder).size_4().text_color(muted))
                    .child(div().flex_1().truncate().child(name.clone()))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(muted)
                            .child(place.clone()),
                    )
            }))
        });
        let commands = self.shown_commands.iter().filter_map(|index| {
            let (name, action) = &self.commands.get(*index)?.value;
            let (name, action) = (*name, action.boxed_clone());
            Some(CommandItem::new().label(name).child(move |window, _| {
                h_flex()
                    .w_full()
                    .justify_between()
                    .child(name)
                    .children(keys::boxes(action.as_ref(), window))
            }))
        });
        let (tables, commands): (Vec<_>, Vec<_>) = (tables.collect(), commands.collect());
        let search = cx.weak_entity();
        let confirm = search.clone();
        Command::new(&self.state)
            .large()
            .bordered(false)
            .filterable(false)
            .placeholder("Search tables and commands")
            .max_h(px(400.))
            .when(!tables.is_empty(), |this| {
                this.group(CommandGroup::new().label("Tables").items(tables))
            })
            .when(!commands.is_empty(), |this| {
                this.group(CommandGroup::new().label("Commands").items(commands))
            })
            .empty(|_, _, cx| {
                div()
                    .p_4()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("Nothing found")
            })
            .footer(|_, _, cx| {
                div()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Finds the tables and views of folders you have opened in the sidebar.")
            })
            .on_query(move |text, _, cx| {
                // Fails only when the search is closing.
                let _ = search.update(cx, |search, cx| search.find(text, cx));
            })
            .on_confirm(move |index, window, cx| {
                let _ = confirm.update(cx, |search, cx| search.choose(index, window, cx));
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        Role, TestAppContext,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use timora_core::Table;

    use super::*;
    use crate::testing::{Setup, Ui};

    fn options(ui: &Ui, cx: &mut TestAppContext) -> Vec<String> {
        ui.with(cx, |window, _| {
            let options = window.find_all_by_role(Role::ListBoxOption);
            let labels = options.iter().filter_map(|option| option.label());
            labels.map(str::to_owned).collect()
        })
    }

    fn search(ui: &Ui, text: &str, cx: &mut TestAppContext) {
        ui.with(cx, |window, cx| window.press("secondary-p", cx));
        // The list needs a second frame.
        ui.wait_until("the search", cx, |window| {
            !window.find_all_by_role(Role::ListBoxOption).is_empty()
        });
        ui.with(cx, |window, cx| window.input(text, cx));
        ui.with(cx, |_, _| ());
    }

    #[gpui_kit::test]
    fn finds_loaded_tables_and_commands(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let tables = ["orders", "order lines", "customers"].map(|name| {
            let table = Table {
                schema: None,
                name: name.into(),
            };
            (table.name, 1)
        });
        let shop = [("dbo".to_owned(), tables.into())];
        let shop = shop.into_iter().collect();
        setup.driver.state().databases.insert("shop".into(), shop);
        let ui = setup.open(cx);
        ui.fill_form("server", cx);
        ui.click("save-connection", cx);
        // The form is there until its animation ends.
        ui.wait(cx);
        ui.click_row("server", cx);
        ui.wait_for_rows(&["server, connected", "shop"], cx);

        search(&ui, "order", cx);
        assert!(options(&ui, cx).is_empty(), "nothing is loaded yet");
        ui.with(cx, |window, cx| window.press("escape", cx));
        ui.with(cx, |window, cx| window.press("escape", cx));

        ui.open_tables("shop", cx);
        ui.wait_until("the counts", cx, |window| {
            let rows = window.find_all_by_role(Role::TreeItem);
            rows.iter()
                .any(|row| row.label() == Some("orders, ~1 rows"))
        });
        ui.click_row("server", cx);
        ui.wait_for_rows(&["server, connected"], cx);
        ui.click("toggle-sidebar", cx);

        search(&ui, "ORDERS", cx);
        assert_eq!(options(&ui, cx), ["orders, shop, server"]);
        ui.with(cx, |window, cx| window.press("enter", cx));
        // It is in the sidebar, which was hidden and collapsed.
        ui.wait_until("the table", cx, |window| {
            let rows = window.find_all_by_role(Role::TreeItem);
            let mut selected = rows.iter().filter(|row| row.selected() == Some(true));
            selected.any(|row| row.label() == Some("orders, ~1 rows"))
        });

        // Commands work as from the menu, and typing goes to the new tab.
        search(&ui, "new qu", cx);
        assert_eq!(options(&ui, cx), ["New Query"]);
        ui.with(cx, |window, cx| window.press("enter", cx));
        ui.with(cx, |window, cx| window.input("SELECT 1", cx));
        let text = ui.with(cx, |window, _| {
            let editors = window.find_all_by_role(Role::MultilineTextInput);
            editors[0].value().unwrap_or_default().to_owned()
        });
        assert_eq!(text, "SELECT 1");

        // Also from the start screen, with the mouse.
        ui.quit(cx);
        let ui = Setup::new().open(cx);
        ui.click("start-search", cx);
        ui.with(cx, |window, cx| window.input("add", cx));
        ui.with(cx, |window, cx| window.press("enter", cx));
        assert!(ui.form_is_open(cx));
    }

    #[test]
    fn names_that_start_with_the_text_come_first() {
        let entries: Vec<_> = ["archive.orders", "customers", "order lines", "orders"]
            .map(|name| Entry {
                name: name.into(),
                value: (),
            })
            .into();
        assert_eq!(matching(&entries, " Order "), [2, 3, 0]);
        assert_eq!(matching(&entries, "lines order"), [2]);
        assert_eq!(matching(&entries, ""), [0, 1, 2, 3]);
        assert!(matching(&entries, "x").is_empty());
    }
}
