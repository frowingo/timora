//! Open queries, in tabs.

mod closing;
mod export;
mod export_all;
mod highlight;
mod output;
mod result;
mod tab;

use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, actions,
    assets::IconName,
    component::{
        Sizable as _,
        button::{Button, ButtonVariants as _},
        spinner::Spinner,
        tab::{Tab, TabBar},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
};

use crate::connections::{Connections, SavedConnection};

use tab::QueryTab;

pub use closing::ask_to_quit;

actions!(
    query,
    [
        NewQuery,
        CloseQuery,
        RunQuery,
        CancelQuery,
        CopyResult,
        CopyWithNames
    ]
);

/// Open queries: a tab bar and the active one.
///
/// There is always at least one tab, so `active` is always a valid index.
pub struct QueryPane {
    connections: Entity<Connections>,
    tabs: Vec<OpenTab>,
    active: usize,
    opened: usize,
}

struct OpenTab {
    view: Entity<QueryTab>,
    /// The tab bar shows which queries run.
    _changes: Subscription,
}

impl QueryPane {
    pub fn new(
        connections: Entity<Connections>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut pane = Self {
            connections,
            tabs: Vec::new(),
            active: 0,
            opened: 0,
        };
        pane.open(window, cx);
        pane
    }

    /// Opens an empty query in a new tab and focuses it. It uses the connection
    /// of the active one.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.opened += 1;
        let (number, connections) = (self.opened, self.connections.clone());
        let from = self.tabs.get(self.active).map(|tab| tab.view.clone());
        let view = cx.new(|cx| QueryTab::new(number, from.as_ref(), connections, window, cx));
        self.tabs.push(OpenTab {
            _changes: cx.observe(&view, |_, _, cx| cx.notify()),
            view,
        });
        self.activate(self.tabs.len() - 1, window, cx);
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
        let mut tabs = self.tabs.iter();
        let Some(index) = tabs.position(|tab| tab.view.read(cx).number() == number) else {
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
        cx.notify();
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .map(|tab| {
                let tab = tab.view.read(cx);
                (tab.number(), tab.title(), tab.is_running())
            })
            .collect();
        TabBar::new("query-tabs")
            .selected_index(self.active)
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                this.activate(*index, window, cx);
            }))
            .children(tabs.into_iter().map(|(number, title, running)| {
                let close = format!("Close {title}");
                Tab::new()
                    .label(title)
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

impl Render for QueryPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .min_w_0()
            .child(self.render_tabs(cx))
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
