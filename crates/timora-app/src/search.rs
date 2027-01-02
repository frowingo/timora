//! Finds tables and commands by name, from the title bar.
//!
//! It looks through what the sidebar knows of the open connections, and lets it load the
//! tables of databases that the user has not opened there.

use std::time::Duration;

use gpui_kit::{
    Action, App, AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Subscription, Task, Window,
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
    connections::{AddConnection, ConnectionId},
    explorer::{Coverage, Explorer, FoundTable, Offer},
    files::OpenFolder,
    icons, keys,
    query::{
        Beautify, CancelQuery, CloseQuery, NewQuery, OpenFile, RunQuery, SaveQuery, SaveQueryAs,
    },
    theme::{UseDarkAppearance, UseLightAppearance, UseMonarch, UseMorpho, UseSystemAppearance},
    workspace::{
        OpenSettings, ShowConnections, ShowFiles, ShowHistory, ToggleResults, ToggleSidebar,
    },
};

/// The most tables shown at once. Typing more is faster than scrolling further.
const LIMIT: usize = 100;

/// The tables of many databases can arrive one after another.
const PAUSE: Duration = Duration::from_millis(100);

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
    explorer: Entity<Explorer>,
    /// What was typed.
    text: String,
    coverage: Coverage,
    /// Takes over what the sidebar has loaded.
    update: Option<Task<()>>,
    _loading: Subscription,
    state: Entity<CommandState>,
    commands: Vec<Entry<(&'static str, Box<dyn Action>)>>,
    tables: Vec<Entry<FoundTable>>,
    /// The positions of those that match, the best ones first.
    shown_commands: Vec<usize>,
    shown_tables: Vec<usize>,
}

enum Group {
    Tables,
    Offers,
    Commands,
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
        ("Beautify", Box::new(Beautify)),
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
    pub fn open(
        explorer: &Entity<Explorer>,
        used: &[ConnectionId],
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        explorer.update(cx, |explorer, cx| explorer.load_tables(used, cx));
        let search = cx.new(|cx| Self::new(explorer.clone(), window, cx));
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

    fn new(explorer: Entity<Explorer>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let commands = commands().into_iter().map(|(name, action)| Entry {
            name: name.to_lowercase(),
            value: (name, action),
        });
        let loading = cx.observe(&explorer, |search, _, cx| {
            if search.update.is_some() {
                return;
            }
            search.update = Some(cx.spawn(async move |search, cx| {
                cx.background_executor().timer(PAUSE).await;
                // Fails only when the search is closed.
                let _ = search.update(cx, |search, cx| {
                    search.update = None;
                    search.take_over(cx);
                });
            }));
        });
        let mut search = Self {
            explorer,
            text: String::new(),
            coverage: Coverage::default(),
            update: None,
            _loading: loading,
            state: cx.new(|cx| CommandState::new(window, cx)),
            commands: commands.collect(),
            tables: Vec::new(),
            shown_commands: Vec::new(),
            shown_tables: Vec::new(),
        };
        search.take_over(cx);
        search
    }

    /// Looks through what is loaded by now.
    fn take_over(&mut self, cx: &mut Context<Self>) {
        let explorer = self.explorer.read(cx);
        let tables = explorer.tables(cx).into_iter().map(|table| Entry {
            name: table.name.to_lowercase(),
            value: table,
        });
        self.tables = tables.collect();
        self.coverage = explorer.coverage(cx);
        self.find(cx);
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        self.shown_tables = matching(&self.tables, &self.text);
        self.shown_tables.truncate(LIMIT);
        self.shown_commands = matching(&self.commands, &self.text);
        cx.notify();
    }

    /// Databases to search as well. Without a text there is nothing to look for.
    fn offers(&self) -> &[Offer] {
        match self.text.trim().is_empty() {
            true => &[],
            false => &self.coverage.offers,
        }
    }

    /// What was looked through.
    fn status(&self) -> SharedString {
        let databases = |count: usize| match count {
            1 => "1 database".to_owned(),
            _ => format!("{count} databases"),
        };
        let Coverage {
            loading, failed, ..
        } = self.coverage;
        match (loading, failed) {
            (0, 0) => "Finds the tables and views of the open connections.".into(),
            (0, _) => format!("The tables of {} could not be loaded.", databases(failed)).into(),
            (_, _) => format!("Loading the tables of {}…", databases(loading)).into(),
        }
    }

    fn choose(&mut self, index: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        // A group without items is not there.
        let (tables, offers) = (self.shown_tables.len(), self.offers().len());
        let groups = [
            (Group::Tables, tables),
            (Group::Offers, offers),
            (Group::Commands, self.shown_commands.len()),
        ];
        let mut groups = groups.into_iter().filter(|(_, items)| *items > 0);
        let Some((group, _)) = groups.nth(index.section) else {
            return;
        };
        let found = match group {
            Group::Tables => {
                let table = self.shown_tables.get(index.row);
                let table = table.and_then(|index| self.tables.get(*index));
                table.map(|entry| Found::Table(entry.value.clone()))
            }
            Group::Offers => {
                // The search stays open for what it finds.
                if let Some(offer) = self.offers().get(index.row) {
                    let connection = offer.connection;
                    self.explorer.update(cx, |explorer, cx| {
                        explorer.load_all_tables(connection, cx);
                    });
                    self.take_over(cx);
                }
                return;
            }
            Group::Commands => {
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
        let offers = self.offers().iter().map(|offer| {
            let label = match offer.databases {
                1 => format!("Search 1 more database of “{}”", offer.name),
                count => format!("Search {count} more databases of “{}”", offer.name),
            };
            let label = SharedString::from(label);
            CommandItem::new()
                .label(label.clone())
                .child(move |_, _| div().truncate().child(label.clone()))
        });
        let offers: Vec<_> = offers.collect();
        let status = self.status();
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
            .when(!offers.is_empty(), |this| {
                this.group(
                    CommandGroup::new()
                        .label("Needs a connection to each database")
                        .items(offers),
                )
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
            .footer(move |_, _, cx| {
                div()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(status.clone())
            })
            .on_query(move |text, _, cx| {
                // Fails only when the search is closing.
                let _ = search.update(cx, |search, cx| {
                    search.text = text.to_string();
                    search.find(cx);
                });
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

    /// The search looks at what is loaded every now and then.
    fn wait_for_options(ui: &Ui, expected: &[&str], cx: &mut TestAppContext) {
        let started = std::time::Instant::now();
        while options(ui, cx) != expected {
            let shown = options(ui, cx);
            assert!(started.elapsed().as_secs() < 20, "{shown:?}");
            std::thread::sleep(Duration::from_millis(5));
            cx.executor().advance_clock(PAUSE);
            cx.run_until_parked();
        }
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

        // Nothing is open in the sidebar yet.
        search(&ui, "order", cx);
        let expected = ["order lines, shop, server", "orders, shop, server"];
        wait_for_options(&ui, &expected, cx);
        let asked = |request: &str| {
            let state = setup.driver.state();
            state.asked.iter().filter(|asked| *asked == request).count()
        };
        assert_eq!(asked("tables shop"), 1);
        assert_eq!(asked("counts shop"), 0, "only the sidebar shows them");
        ui.wait_for_rows(&["server, connected", "shop"], cx);
        ui.with(cx, |window, cx| window.press("escape", cx));
        ui.with(cx, |window, cx| window.press("escape", cx));

        // What the user opens is loaded again, because it can be old.
        ui.open_tables("shop", cx);
        ui.wait_until("the counts", cx, |window| {
            let rows = window.find_all_by_role(Role::TreeItem);
            rows.iter()
                .any(|row| row.label() == Some("orders, ~1 rows"))
        });
        assert_eq!(asked("tables shop"), 2);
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

    /// A connection to a database can wake it up, and then it costs money.
    #[gpui_kit::test]
    fn databases_with_their_own_connection_are_offered(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.driver.state().separate = true;
        for name in ["archive", "sales", "shop"] {
            let tables = [("dbo".to_owned(), vec![(format!("{name}_orders"), 1)])];
            let tables = tables.into_iter().collect();
            setup.driver.state().databases.insert(name.into(), tables);
        }
        let failure = ("connect archive".to_owned(), "It is paused.".to_owned());
        setup.driver.state().failing.extend([failure]);
        let ui = setup.open(cx);
        ui.fill_form("server", cx);
        ui.fill("connection-database", "shop", cx);
        ui.click("save-connection", cx);
        ui.wait(cx);
        ui.click_row("server", cx);
        ui.wait_for_rows(&["server, connected", "archive", "sales", "shop"], cx);

        search(&ui, "orders", cx);
        let offer = "Search 2 more databases of “server”";
        let shop = "shop_orders, shop, server";
        wait_for_options(&ui, &[shop, offer], cx);
        assert!(!setup.driver.state().asked.contains(&"connect sales".into()));

        ui.with(cx, |window, cx| window.press("down", cx));
        ui.with(cx, |window, cx| window.press("enter", cx));
        // The offer is gone.
        wait_for_options(&ui, &["sales_orders, sales, server", shop], cx);
        // Only the one to the first database stays open.
        ui.wait_until("the end of the connections", cx, |_| {
            setup
                .driver
                .sessions
                .load(std::sync::atomic::Ordering::SeqCst)
                == 1
        });
    }

    /// Nothing is open in the sidebar, but a query is connected.
    #[gpui_kit::test]
    fn connections_of_queries_are_searched(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let tables = [("dbo".to_owned(), vec![("orders".to_owned(), 1)])];
        let tables = tables.into_iter().collect();
        setup
            .driver
            .state()
            .databases
            .insert("master".into(), tables);
        let ui = setup.open(cx);
        ui.click("start-query", cx);
        ui.fill_form("server", cx);
        ui.click("save-connection", cx);
        ui.pick("choose-connection", "server", cx);
        ui.wait_until("the databases", cx, |_| {
            setup.driver.state().asked.contains(&"databases".into())
        });
        ui.wait(cx);

        search(&ui, "orders", cx);
        wait_for_options(&ui, &["orders, master, server"], cx);
        ui.wait_for_rows(&["server, connected"], cx);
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
