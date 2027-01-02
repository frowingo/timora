use gpui_kit::{
    App, AppContext as _, Context, Entity, ExternalPaths, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, TestSupportExt as _, WeakEntity, Window, actions,
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Root, Selectable as _, Sizable as _, TitleBar,
        WindowExt as _,
        button::{Button, ButtonCustomVariant, ButtonVariant, ButtonVariants as _},
        h_flex,
        resizable::{h_resizable, resizable_panel},
        status_bar::StatusBar,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, rems,
};

use std::{path::PathBuf, time::Duration};

use crate::{
    connections::{AddConnection, Connections, SavedConnection, open_form},
    explorer::{Browse, Explorer},
    files::{FilesPanel, OpenFolder, OpenPath},
    history::{HistoryPanel, Reopen},
    icons, keys,
    query::{
        Beautify, CancelQuery, CloseQuery, DROP_GROUP, NewQuery, OpenFile, PaneEvent, QueryPane,
        Restored, RunQuery, SaveQuery, SaveQueryAs, TabFolder, see_drags,
    },
    search,
    settings::SettingsPanel,
    theme::{self, ThemeChoice},
};

actions!(
    workspace,
    [
        Search,
        OpenSettings,
        ShowConnections,
        ShowFiles,
        ShowHistory,
        ToggleSidebar,
        ToggleResults
    ]
);

pub const KEY_CONTEXT: &str = "Workspace";
/// How long closing the window waits for the disk.
const PATIENCE: Duration = Duration::from_secs(3);

/// What the sidebar shows.
#[derive(Clone, Copy, PartialEq)]
enum View {
    Connections,
    Files,
    History,
    Settings,
}

/// The main window: connections on the left, queries on the right.
///
/// It only arranges features. Their state and logic live in their own modules.
pub struct Workspace {
    connections: Entity<Connections>,
    explorer: Entity<Explorer>,
    queries: Entity<QueryPane>,
    files: Entity<FilesPanel>,
    history: Entity<HistoryPanel>,
    settings: Entity<SettingsPanel>,
    view: View,
    shows_sidebar: bool,
    /// Waits for what the user chooses in the search. It has to outlive its dialog
    /// for the answer to arrive.
    searching: Option<(Entity<search::Search>, Subscription)>,
    /// Writes the tabs a last time before the window closes.
    closing: Option<Task<()>>,
    /// The user agreed to lose changed rows that are not saved.
    rows_may_go: bool,
    _subscriptions: [Subscription; 9],
}

impl Workspace {
    /// `data` is the folder that keeps the history and the list of folders.
    pub fn new(
        connections: Entity<Connections>,
        tabs: (TabFolder, Restored),
        data: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        theme::follow_system(window, cx);
        let explorer = cx.new(|cx| Explorer::new(connections.clone(), cx));
        let queries = cx.new(|cx| QueryPane::new(connections.clone(), &explorer, tabs, window, cx));
        let kept = |name: &str| data.as_ref().map(|data| data.join(name));
        let files = cx.new(|cx| FilesPanel::new(kept("folders.json"), window, cx));
        let history = cx.new(|cx| HistoryPanel::new(kept("history.json"), window, cx));
        let workspace = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            workspace
                .update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        Self {
            connections,
            settings: cx.new(|cx| SettingsPanel::new(window, cx)),
            view: View::Connections,
            shows_sidebar: true,
            searching: None,
            closing: None,
            rows_may_go: false,
            _subscriptions: [
                cx.observe_window_appearance(window, |_, window, cx| {
                    theme::follow_system(window, cx);
                }),
                // The choice may be to follow the system again.
                cx.observe_global_in::<ThemeChoice>(window, |_, window, cx| {
                    theme::follow_system(window, cx);
                }),
                // The status bar says what is connected.
                cx.observe(&explorer, |_, _, cx| cx.notify()),
                cx.observe(&queries, |_, _, cx| cx.notify()),
                cx.subscribe_in(&explorer, window, |this, _, event: &Browse, window, cx| {
                    this.queries
                        .update(cx, |queries, cx| queries.browse(event, window, cx));
                }),
                cx.subscribe_in(&queries, window, |this, _, event, window, cx| match event {
                    PaneEvent::Ran(query) => this
                        .history
                        .update(cx, |history, cx| history.add(query.clone(), cx)),
                    PaneEvent::Folders(folders) => {
                        this.show(View::Files, window, cx);
                        this.files
                            .update(cx, |files, cx| files.add(folders.clone(), cx));
                    }
                }),
                cx.subscribe_in(&files, window, |this, _, OpenPath(path), window, cx| {
                    this.queries.update(cx, |queries, cx| {
                        queries.open_paths(vec![path.clone()], window, cx);
                    });
                }),
                cx.subscribe_in(&history, window, |this, _, Reopen(query), window, cx| {
                    this.queries
                        .update(cx, |queries, cx| queries.reopen(query, window, cx));
                }),
                // The user may come back from a program that changed files.
                cx.observe_window_activation(window, |this, window, cx| {
                    if window.is_window_active() && this.shows_sidebar && this.view == View::Files {
                        this.files.update(cx, |files, cx| files.refresh(cx));
                    }
                }),
            ],
            files,
            history,
            explorer,
            queries,
        }
    }

    /// Closes the window, which quits the app. What was open comes back at the
    /// next start, so there is nothing to ask.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_close(window, cx) {
            window.remove_window();
        }
    }

    /// Whether the open tabs are on disk. Otherwise this writes them first and
    /// closes the window then.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.closing.is_some() {
            return false;
        }
        let show = |pane: &mut QueryPane, cx: &mut Context<_>| pane.show_unsaved_rows(window, cx);
        if !self.rows_may_go && self.queries.update(cx, show) {
            // Another question, or this one, can be open already.
            if !window.has_active_dialog(cx) {
                ask_to_lose_rows(cx.weak_entity(), window, cx);
            }
            return false;
        }
        let Some(save) = self.queries.update(cx, |pane, cx| pane.save_tabs(cx)) else {
            self.queries.update(cx, |pane, cx| pane.cancel_all(cx));
            return true;
        };
        self.closing = Some(cx.spawn_in(window, async move |this, cx| {
            let too_long = cx.background_executor().timer(PATIENCE);
            let saved = tokio::select! {
                saved = save => saved,
                () = too_long => Err("The disk did not answer in time.".into()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.closing = None;
                this.rows_may_go = false;
                match saved {
                    Err(error) if this.queries.read(cx).has_unsaved_text(cx) => {
                        ask_to_quit(error, window, cx);
                    }
                    _ => {
                        this.queries.update(cx, |pane, cx| pane.cancel_all(cx));
                        window.remove_window();
                    }
                }
            });
        }));
        false
    }

    /// The names of the connections that the explorer or a query has open. An
    /// open session keeps the name it had if its connection now leads elsewhere.
    fn connected(&self, cx: &App) -> Vec<SharedString> {
        let explorer = self.explorer.read(cx).connected(cx);
        let queries = self.queries.read(cx).connected(cx);
        let mut open: Vec<&SavedConnection> = Vec::new();
        for connection in explorer.chain(queries) {
            if !open
                .iter()
                .any(|known| known.id == connection.id && known.leads_to_same_place(connection))
            {
                open.push(connection);
            }
        }
        open.iter()
            .map(|connection| SharedString::from(&connection.name))
            .collect()
    }
}

impl Workspace {
    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shows_sidebar = !self.shows_sidebar;
        if !self.shows_sidebar {
            // Shortcuts do nothing while something hidden has the focus.
            self.queries.update(cx, |pane, cx| pane.focus(window, cx));
        }
        cx.notify();
    }

    /// Shows a view in the sidebar.
    fn show(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        self.view = view;
        self.shows_sidebar = true;
        // What had the focus may be gone.
        match view {
            View::Connections => self.queries.update(cx, |pane, cx| pane.focus(window, cx)),
            View::Files => {
                self.files.focus_handle(cx).focus(window, cx);
                self.files.update(cx, |files, cx| files.refresh(cx));
            }
            View::History => self.history.focus_handle(cx).focus(window, cx),
            View::Settings => {
                self.settings.focus_handle(cx).focus(window, cx);
                self.settings
                    .update(cx, |settings, cx| settings.list_fonts(window, cx));
            }
        }
        cx.notify();
    }

    /// Which view the sidebar shows. The button of the current one hides it.
    fn render_activity_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = theme::colors(cx);
        let button = |id: &'static str, view: View, icon: Icon, label: &'static str| {
            let shown = self.shows_sidebar && self.view == view;
            let foreground = match shown {
                true => colors.activity_bar_active_foreground,
                false => colors.activity_bar_foreground,
            };
            let variant = ButtonCustomVariant::new(cx)
                .foreground(foreground)
                .hover_foreground(colors.activity_bar_active_foreground)
                .hover(colors.activity_bar_active.opacity(0.5))
                .active(colors.activity_bar_active);
            Button::new(id)
                .custom(variant)
                .selected(shown)
                .aria_selected(shown)
                .size(px(38.))
                .p_0()
                .child(icon.size_5())
                .accessibility_label(label)
                .tooltip(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    match this.shows_sidebar && this.view == view {
                        true => this.toggle_sidebar(window, cx),
                        false => this.show(view, window, cx),
                    }
                }))
        };
        v_flex()
            .w(px(52.))
            .h_full()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .py(px(7.))
            .bg(colors.activity_bar)
            .child(
                v_flex()
                    .gap_1()
                    .child(button(
                        "show-connections",
                        View::Connections,
                        icons::server(),
                        "Connections",
                    ))
                    .child(button(
                        "show-files",
                        View::Files,
                        Icon::new(IconName::Folder),
                        "Files",
                    ))
                    .child(button(
                        "show-history",
                        View::History,
                        icons::history(),
                        "History",
                    )),
            )
            .child(button(
                "show-settings",
                View::Settings,
                Icon::new(IconName::Settings),
                "Settings",
            ))
    }

    fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The answer to a question comes first.
        if window.has_active_dialog(cx) {
            return;
        }
        let used = self.queries.read(cx).connected(cx);
        let used: Vec<_> = used.map(|connection| connection.id).collect();
        let search = search::Search::open(&self.explorer, &used, window, cx);
        let answer = cx.subscribe_in(
            &search,
            window,
            |this, _, found: &search::Found, window, cx| match found {
                search::Found::Table(table) => {
                    this.show(View::Connections, window, cx);
                    this.explorer
                        .update(cx, |explorer, cx| explorer.show_table(table, cx));
                    cx.notify();
                }
                search::Found::Command(action) => {
                    // Commands go to what has the focus.
                    this.queries.update(cx, |pane, cx| pane.focus(window, cx));
                    window.dispatch_action(action.boxed_clone(), cx);
                }
            },
        );
        self.searching = Some((search, answer));
    }

    /// In the middle of the title bar.
    fn render_search(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let label = "Search tables and commands";
        Button::new("search")
            .outline()
            .small()
            .w_full()
            .max_w(px(460.))
            .accessibility_label(label)
            .child(
                h_flex()
                    .gap_2()
                    .text_color(cx.theme().muted_foreground)
                    .child(Icon::new(IconName::Search).small())
                    .child(label)
                    .children(keys::text(&Search, window)),
            )
            .on_click(cx.listener(|this, _, window, cx| this.search(window, cx)))
    }

    fn render_window_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let results = self.queries.read(cx).shows_results(cx);
        let label = |shown, what| match shown {
            true => format!("Hide {what}"),
            false => format!("Show {what}"),
        };
        let button = |id: &'static str, icon, label: String| {
            Button::new(id)
                .ghost()
                .small()
                .icon(icon)
                .accessibility_label(label.clone())
                .tooltip(label)
        };
        h_flex()
            .flex_1()
            .justify_end()
            // As wide as the window buttons on the left, so that the search is
            // in the middle of the window.
            .when(cfg!(target_os = "macos"), |this| this.ml(px(80.)))
            .px_2()
            .gap_1()
            .child(
                button(
                    "toggle-sidebar",
                    IconName::PanelLeft,
                    label(self.shows_sidebar, "Sidebar"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx))),
            )
            .child(
                button(
                    "toggle-results",
                    IconName::PanelBottom,
                    label(results.unwrap_or(true), "Results"),
                )
                // Only a query has results.
                .disabled(results.is_none())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.queries
                        .update(cx, |pane, cx| pane.toggle_results(window, cx));
                })),
            )
    }

    /// Where the active tab runs, and how its last run went.
    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let queries = self.queries.read(cx);
        let color = theme::colors(cx).status_bar_foreground;
        let place = queries.active_place(cx).map(|place| {
            let mut label = place.connection.to_string();
            if let Some(database) = &place.database {
                label.push_str(&format!(", {database}"));
            }
            if !place.connected {
                label.push_str(", not connected");
            }
            (place, label)
        });
        let (left, label) = match place {
            Some((place, label)) => {
                let dot = div()
                    .size_1p5()
                    .rounded_full()
                    .border_1()
                    .border_color(color)
                    .when(place.connected, |dot| dot.bg(color));
                let database = place.database.map(|database| {
                    h_flex()
                        .gap_1p5()
                        .child(icons::database().xsmall())
                        .child(database)
                });
                let left = h_flex()
                    .gap_4()
                    .child(h_flex().gap_1p5().child(dot).child(place.connection))
                    .children(database);
                (left, label)
            }
            None => {
                let text = match self.connected(cx).as_slice() {
                    [] => "Not connected".into(),
                    [name] => format!("Connected to {name}"),
                    names => format!("Connected to {} servers", names.len()),
                };
                (h_flex().child(text.clone()), text)
            }
        };
        StatusBar::new()
            .h(rems(1.625))
            .flex_shrink_0()
            .py_0()
            .px_3()
            .text_color(color)
            .left(
                left.id("connection-status")
                    .role(gpui_kit::Role::Status)
                    .aria_label(label)
                    .test_support(),
            )
            .right(queries.status().clone())
    }
}

/// Only if the open tabs could not be kept.
/// Changed rows are nowhere else, unlike the text of a query.
fn ask_to_lose_rows(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        let workspace = workspace.clone();
        alert
            .title("Quit without saving the changed rows?")
            .description("They are not in the database and will be lost.")
            .show_cancel(true)
            .ok_text("Quit")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                // Fails only when the window is closing.
                let _ = workspace.update(cx, |workspace, cx| {
                    workspace.rows_may_go = true;
                    workspace.close(window, cx);
                });
                true
            })
    });
}

fn ask_to_quit(error: SharedString, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        alert
            .title("Quit and lose the open tabs?")
            .description(format!(
                "Timora couldn’t keep them for the next start. {error} Cancel to save what you \
                 need to a file."
            ))
            .show_cancel(true)
            .ok_text("Quit")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(|_, window, _| {
                window.remove_window();
                true
            })
    });
}

/// Closes every window. The app ends with the last one, see `main`.
pub fn quit(cx: &mut App) {
    let mut found = false;
    for window in cx.windows() {
        // Fails for a window that is already gone, or of another kind.
        let closed = window.downcast::<Root>().map(|window| {
            window.update(cx, |root, window, cx| {
                let view = root.view().clone().downcast::<Workspace>().ok()?;
                // `root` is in use, and closing needs it.
                window.defer(cx, move |window, cx| {
                    view.update(cx, |workspace, cx| workspace.close(window, cx));
                });
                Some(())
            })
        });
        found |= matches!(closed, Some(Ok(Some(()))));
    }
    if !found {
        cx.quit();
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("workspace")
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .key_context(KEY_CONTEXT)
            // Handled here rather than in the pane so that the commands work
            // wherever the focus is.
            .on_action(cx.listener(|this, _: &NewQuery, window, cx| {
                this.queries.update(cx, |pane, cx| pane.open(window, cx));
            }))
            .on_action(cx.listener(|this, _: &CloseQuery, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.close_active(window, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenFile, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.open_files(window, cx));
            }))
            .on_action(cx.listener(|this, _: &SaveQuery, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.save_active(false, window, cx));
            }))
            .on_action(cx.listener(|this, _: &SaveQueryAs, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.save_active(true, window, cx));
            }))
            .on_action(cx.listener(|this, _: &Beautify, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.beautify_active(window, cx));
            }))
            .on_action(cx.listener(|this, _: &RunQuery, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.run_active(window, cx));
            }))
            .on_action(cx.listener(|this, _: &CancelQuery, _, cx| {
                this.queries.update(cx, |pane, cx| pane.cancel_active(cx));
            }))
            .on_action(cx.listener(|this, _: &Search, window, cx| this.search(window, cx)))
            .child(see_drags())
            .group(DROP_GROUP)
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.open_dropped(files, window, cx));
            }))
            .on_action(cx.listener(|this, _: &ShowConnections, window, cx| {
                this.show(View::Connections, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| {
                this.show(View::Files, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowHistory, window, cx| {
                this.show(View::History, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| {
                this.show(View::Files, window, cx);
                this.files.update(cx, |files, cx| files.choose(window, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.show(View::Settings, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &ToggleSidebar, window, cx| this.toggle_sidebar(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleResults, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.toggle_results(window, cx));
            }))
            .on_action(cx.listener(|this, _: &AddConnection, window, cx| {
                // Where the new one will appear.
                this.show(View::Connections, window, cx);
                open_form(&this.connections, None, window, cx);
            }))
            .child(
                TitleBar::new()
                    // Linux only. The other systems ask `on_window_should_close`.
                    .on_close_window(cx.listener(|this, _, window, cx| this.close(window, cx)))
                    .child(div().flex_1())
                    .child(self.render_search(window, cx))
                    .child(self.render_window_buttons(cx)),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_activity_bar(cx))
                    .child(
                        div().flex_1().h_full().min_w_0().child(
                            h_resizable("workspace-panels")
                                .child(
                                    resizable_panel()
                                        .size(px(280.))
                                        .fixed()
                                        .visible(self.shows_sidebar)
                                        .size_range(px(180.)..px(480.))
                                        .child(match self.view {
                                            View::Connections => {
                                                self.explorer.clone().into_any_element()
                                            }
                                            View::Files => self.files.clone().into_any_element(),
                                            View::History => {
                                                self.history.clone().into_any_element()
                                            }
                                            View::Settings => {
                                                self.settings.clone().into_any_element()
                                            }
                                        }),
                                )
                                .child(resizable_panel().child(self.queries.clone())),
                        ),
                    ),
            )
            .child(self.render_status_bar(cx))
    }
}
