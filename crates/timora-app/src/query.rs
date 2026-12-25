//! Open queries, in tabs.

mod closing;
mod document;
mod export;
mod export_all;
mod highlight;
mod json;
mod json_view;
mod kept;
mod kind;
mod output;
mod result;
mod tab;
mod text_file;

use std::{fs, path::PathBuf};

use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, TestSupportExt as _, Window, actions,
    assets::IconName,
    component::{
        Sizable as _, WindowExt as _,
        alert::Alert,
        button::{Button, ButtonVariants as _},
        spinner::Spinner,
        tab::{Tab, TabBar},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
};

use crate::{
    connections::{Connections, SavedConnection},
    explorer::Browse,
};

use document::ReadFile;
use export::Unfinished;
use kept::{Keeper, Tabs};
use tab::{QueryTab, Target};

pub use kept::{Restored, TabFolder};

actions!(
    query,
    [
        NewQuery,
        CloseQuery,
        RunQuery,
        CancelQuery,
        OpenFile,
        SaveQuery,
        SaveQueryAs,
        BeautifyJson,
        CopyResult,
        CopyWithNames,
        CopyAsJson
    ]
);

/// Ending the app does not wait for exports.
pub fn init(cx: &mut App) {
    cx.on_app_quit(|cx| {
        cx.default_global::<Unfinished>().remove();
        async {}
    })
    .detach();
}

/// Open queries: a tab bar and the active one.
///
/// There is always at least one tab, so `active` is always a valid index.
pub struct QueryPane {
    connections: Entity<Connections>,
    tabs: Vec<OpenTab>,
    active: usize,
    /// The highest number that a tab has had.
    opened: usize,
    keeper: Entity<Keeper>,
    /// Something about the kept tabs the user has to know.
    notice: Option<SharedString>,
    /// Reads the files that the user chose.
    opening: Option<Task<()>>,
    _keeper: Subscription,
}

struct OpenTab {
    view: Entity<QueryTab>,
    /// The tab bar shows which queries run.
    _changes: Subscription,
}

impl QueryPane {
    /// Shows the tabs that were open last time, or an empty one.
    pub fn new(
        connections: Entity<Connections>,
        (folder, restored): (TabFolder, Restored),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let keeper = cx.new(|cx| Keeper::new(folder, cx));
        let mut pane = Self {
            connections,
            tabs: Vec::new(),
            active: 0,
            opened: 0,
            _keeper: cx.observe(&keeper, |_, _, cx| cx.notify()),
            keeper,
            notice: restored.notice.map(SharedString::from),
            opening: None,
        };
        let Tabs { tabs, active } = restored.tabs;
        pane.opened = tabs.iter().map(|tab| tab.about.number).max().unwrap_or(0);
        for tab in tabs {
            // Windows whose tabs come together can have used the same numbers.
            let number = match pane.position(tab.about.number, cx) {
                Some(_) => pane.next_number(),
                None => tab.about.number,
            };
            let connections = pane.connections.clone();
            let view = cx.new(|cx| QueryTab::restore(tab, number, connections, window, cx));
            pane.add(view, cx);
        }
        match pane.tabs.is_empty() {
            true => pane.open(window, cx),
            false => pane.activate(active.min(pane.tabs.len() - 1), window, cx),
        }
        pane
    }

    fn next_number(&mut self) -> usize {
        self.opened += 1;
        self.opened
    }

    fn add(&mut self, view: Entity<QueryTab>, cx: &mut Context<Self>) {
        self.tabs.push(OpenTab {
            _changes: cx.observe(&view, |this, _, cx| {
                this.keep(cx);
                cx.notify();
            }),
            view,
        });
    }

    /// Hands over the tabs as they are now, to be written soon.
    fn keep(&self, cx: &mut Context<Self>) {
        let tabs = self.tabs.iter().map(|tab| tab.view.read(cx).kept(cx));
        let tabs = Tabs {
            tabs: tabs.collect(),
            active: self.active,
        };
        self.keeper.update(cx, |keeper, cx| keeper.keep(tabs, cx));
    }

    /// Writes the open tabs now, or returns `None` if they are on disk already.
    pub fn save_tabs(&self, cx: &mut Context<Self>) -> Option<Task<Result<(), SharedString>>> {
        self.keep(cx);
        self.keeper.update(cx, |keeper, cx| {
            (!keeper.is_saved()).then(|| keeper.save_now(cx))
        })
    }

    /// Stops everything that runs, when the window closes.
    pub fn cancel_all(&self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.view.update(cx, |tab, cx| tab.cancel(cx));
        }
    }

    /// Whether quitting without the kept tabs would lose text.
    pub fn has_unsaved_text(&self, cx: &App) -> bool {
        let mut tabs = self.tabs.iter();
        tabs.any(|tab| tab.view.read(cx).has_unsaved_text(cx))
    }

    fn position(&self, number: usize, cx: &App) -> Option<usize> {
        let mut tabs = self.tabs.iter();
        tabs.position(|tab| tab.view.read(cx).number() == number)
    }

    /// Opens an empty query in a new tab and focuses it. It uses the connection
    /// of the active one.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (number, connections) = (self.next_number(), self.connections.clone());
        let from = self.tabs.get(self.active).map(|tab| tab.view.clone());
        let view = cx.new(|cx| QueryTab::new(number, from.as_ref(), connections, window, cx));
        self.add(view, cx);
        self.activate(self.tabs.len() - 1, window, cx);
    }

    /// Opens a tab that shows what is in a table.
    pub fn browse(&mut self, browse: &Browse, window: &mut Window, cx: &mut Context<Self>) {
        if !self.active().read(cx).is_untouched(cx) {
            self.open(window, cx);
        }
        let target = Target {
            connection: browse.connection.clone(),
            database: Some(browse.database.clone().into()),
        };
        let query = browse.query.clone();
        self.active().clone().update(cx, |tab, cx| {
            tab.start(target, query, window, cx);
            tab.focus(window, cx);
        });
    }

    /// Lets the user choose files and opens each in a tab.
    pub fn open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let paths = match chosen.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Err(error)) => {
                    let _ = this.update_in(cx, |_, window, cx| {
                        say(
                            window,
                            cx,
                            "Couldn’t show the open dialog",
                            format!("{error}."),
                        );
                    });
                    return;
                }
                _ => return,
            };
            let mut failed = Vec::new();
            for path in paths {
                let Ok(open) = this.read_with(cx, |this, cx| this.open_paths(cx)) else {
                    return;
                };
                let read = cx.background_spawn({
                    let path = path.clone();
                    async move {
                        let same = |other: &PathBuf| match fs::canonicalize(&path) {
                            Ok(real) => fs::canonicalize(other).is_ok_and(|other| other == real),
                            Err(_) => false,
                        };
                        match open.into_iter().find(|(_, other)| same(other)) {
                            Some((number, _)) => Ok(Err(number)),
                            None => ReadFile::read(path).map(Ok),
                        }
                    }
                });
                let read = read.await;
                let shown = this.update_in(cx, |this, window, cx| match read {
                    Ok(Ok(file)) => this.show_file(file, window, cx),
                    Ok(Err(number)) => {
                        if let Some(index) = this.position(number, cx) {
                            this.activate(index, window, cx);
                        }
                    }
                    Err(error) => {
                        let name = path.file_name().unwrap_or(path.as_os_str());
                        failed.push((name.to_string_lossy().into_owned(), error));
                    }
                });
                if shown.is_err() {
                    return;
                }
            }
            let (title, text) = match failed.as_slice() {
                [] => return,
                [(name, error)] => (format!("Couldn’t open “{name}”"), error.clone()),
                several => {
                    let lines = several
                        .iter()
                        .map(|(name, error)| format!("“{name}”: {error}"));
                    let lines: Vec<_> = lines.collect();
                    let title = format!("Couldn’t open {} files", several.len());
                    (title, lines.join(" "))
                }
            };
            let _ = this.update_in(cx, |_, window, cx| say(window, cx, title, text));
        }));
    }

    fn open_paths(&self, cx: &App) -> Vec<(usize, PathBuf)> {
        let tabs = self.tabs.iter().map(|tab| tab.view.read(cx));
        tabs.filter_map(|tab| Some((tab.number(), tab.document.path()?.to_owned())))
            .collect()
    }

    fn show_file(&mut self, file: ReadFile, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.active().read(cx);
        let replaced = before.is_untouched(cx).then(|| before.number());
        self.open(window, cx);
        self.active()
            .clone()
            .update(cx, |tab, cx| tab.show_file(file, window, cx));
        if let Some(number) = replaced {
            self.close(number, window, cx);
        }
    }

    pub fn save_active(&mut self, elsewhere: bool, window: &mut Window, cx: &mut Context<Self>) {
        // It could be the question whether to save.
        if window.has_active_dialog(cx) {
            return;
        }
        self.active()
            .clone()
            .update(cx, |tab, cx| tab.save(elsewhere, window, cx).detach());
    }

    pub fn beautify_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active()
            .clone()
            .update(cx, |tab, cx| tab.beautify(window, cx));
    }

    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.active().read(cx).number();
        self.ask_to_close(number, window, cx);
    }

    pub fn run_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active()
            .clone()
            .update(cx, |tab, cx| tab.run(window, cx));
    }

    pub fn cancel_active(&mut self, cx: &mut Context<Self>) {
        self.active().clone().update(cx, |tab, cx| tab.cancel(cx));
    }

    /// The connections the queries have open sessions on, with the details that
    /// each session uses.
    pub fn connected<'a>(
        &'a self,
        cx: &'a gpui_kit::App,
    ) -> impl Iterator<Item = &'a SavedConnection> {
        self.tabs
            .iter()
            .filter_map(|tab| tab.view.read(cx).connected())
    }

    fn active(&self) -> &Entity<QueryTab> {
        &self.tabs[self.active].view
    }

    /// Closes a tab, which also cancels its query and closes its session.
    fn close(&mut self, number: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.position(number, cx) else {
            return;
        };
        if self.tabs.len() == 1 {
            // The new one takes over the connection of the closed one.
            self.open(window, cx);
        }
        self.tabs.remove(index);
        let active = active_after_close(self.active, index, self.tabs.len());
        self.activate(active, window, cx);
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index;
        self.active()
            .clone()
            .update(cx, |tab, cx| tab.focus(window, cx));
        self.keep(cx);
        cx.notify();
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .map(|tab| {
                let tab = tab.view.read(cx);
                let changed = tab.document.is_changed();
                (tab.number(), tab.title(), changed, tab.is_running())
            })
            .collect();
        TabBar::new("query-tabs")
            .selected_index(self.active)
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                this.activate(*index, window, cx);
            }))
            .children(tabs.into_iter().map(|(number, title, changed, running)| {
                let close = format!("Close {title}");
                Tab::new()
                    .label(match changed {
                        true => format!("{title} •").into(),
                        false => title,
                    })
                    .when(running, |tab| {
                        tab.prefix(div().pl_2().child(Spinner::new().xsmall()))
                    })
                    .suffix(
                        Button::new(("close-query", number))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .accessibility_label(close)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.ask_to_close(number, window, cx);
                            })),
                    )
            }))
            .suffix(
                Button::new("new-query")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .accessibility_label("New Query")
                    .tooltip_with_action("New Query", &NewQuery, None)
                    .on_click(cx.listener(|this, _, window, cx| this.open(window, cx))),
            )
    }
}

impl QueryPane {
    fn render_notices(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let problem = self.keeper.read(cx).problem().map(|why| {
            let text = format!(
                "Your open tabs will not be there at the next start. {why} Save what you need to \
                 a file."
            );
            Alert::error("tabs-problem", text).title("Couldn’t keep the open tabs")
        });
        let notice = self.notice.clone().map(|notice| {
            Alert::warning("tabs-notice", notice).on_close(cx.listener(|this, _, _, cx| {
                this.notice = None;
                cx.notify();
            }))
        });
        let text = self.keeper.read(cx).problem().or(self.notice.as_ref())?;
        Some(
            v_flex()
                .id("kept-tabs-notice")
                .role(gpui_kit::Role::Group)
                .aria_label(text.clone())
                .test_support()
                .flex_shrink_0()
                .p_2()
                .gap_2()
                .children(problem)
                .children(notice),
        )
    }
}

fn say(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
) {
    let (title, text) = (title.into(), text.into());
    window.open_alert_dialog(cx, move |alert, _, _| {
        alert.title(title.clone()).description(text.clone())
    });
}

impl Render for QueryPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .min_w_0()
            .child(self.render_tabs(cx))
            .children(self.render_notices(cx))
            .child(div().flex_1().min_h_0().child(self.active().clone()))
    }
}

/// The tab to show after the one at `closed` was removed, leaving `remaining`.
///
/// Keeps the same tab active when possible. When the active tab itself was
/// closed, its right neighbour takes over, or the last tab if there is none.
fn active_after_close(active: usize, closed: usize, remaining: usize) -> usize {
    let shifted = if closed < active { active - 1 } else { active };
    shifted.min(remaining - 1)
}

#[cfg(test)]
mod tests;
