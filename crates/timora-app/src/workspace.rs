use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Root, Theme, TitleBar, WindowExt as _,
        dialog::DialogId,
        resizable::{h_resizable, resizable_panel},
        status_bar::StatusBar,
        v_flex,
    },
    div, px,
};

use crate::{
    connections::{AddConnection, Connections, SavedConnection, open_form},
    explorer::Explorer,
    query::{CancelQuery, CloseQuery, NewQuery, QueryPane, RunQuery, ask_to_quit},
};

pub const KEY_CONTEXT: &str = "Workspace";

/// The main window: connections on the left, queries on the right.
///
/// It only arranges features. Their state and logic live in their own modules.
pub struct Workspace {
    connections: Entity<Connections>,
    explorer: Entity<Explorer>,
    queries: Entity<QueryPane>,
    /// The last question whether to quit. It may be closed already.
    question: Option<DialogId>,
    _subscriptions: [Subscription; 3],
}

impl Workspace {
    pub fn new(
        connections: Entity<Connections>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Theme::sync_system_appearance(Some(window), cx);
        let explorer = cx.new(|cx| Explorer::new(connections.clone(), cx));
        let queries = cx.new(|cx| QueryPane::new(connections.clone(), window, cx));
        let workspace = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            workspace
                .update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        Self {
            connections,
            question: None,
            _subscriptions: [
                cx.observe_window_appearance(window, |_, window, cx| {
                    Theme::sync_system_appearance(Some(window), cx);
                }),
                // The status bar says what is connected.
                cx.observe(&explorer, |_, _, cx| cx.notify()),
                cx.observe(&queries, |_, _, cx| cx.notify()),
            ],
            explorer,
            queries,
        }
    }

    /// Closes the window, which quits the app, and asks first if text would be
    /// lost.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_close(window, cx) {
            window.remove_window();
        }
    }

    /// Whether nothing would be lost. Otherwise this asks, and closes the window
    /// if the user agrees.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.queries.read(cx).loses(cx).is_none() {
            return true;
        }
        if let Some(earlier) = self.question.take() {
            window.close_dialog_by_id(earlier, cx);
        }
        self.question = Some(ask_to_quit(&self.queries, window, cx, |window, _| {
            window.remove_window();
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

/// Closes every window. The app ends with the last one, see `main`.
pub fn quit(cx: &mut App) {
    let mut found = false;
    for window in cx.windows() {
        // Fails for a window that is already gone, or of another kind.
        let closed = window.downcast::<Root>().map(|window| {
            window.update(cx, |root, window, cx| {
                let view = root.view().clone().downcast::<Workspace>().ok()?;
                // `root` is in use, and asking needs it.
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = match self.connected(cx).as_slice() {
            [] => SharedString::from("Not connected"),
            [name] => format!("Connected to {name}").into(),
            names => format!("Connected to {} servers", names.len()).into(),
        };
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
            .on_action(cx.listener(|this, _: &RunQuery, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.run_active(window, cx));
            }))
            .on_action(cx.listener(|this, _: &CancelQuery, _, cx| {
                this.queries.update(cx, |pane, cx| pane.cancel_active(cx));
            }))
            .on_action(cx.listener(|this, _: &AddConnection, window, cx| {
                open_form(&this.connections, None, window, cx);
            }))
            .child(
                TitleBar::new()
                    // Linux only. The other systems ask `on_window_should_close`.
                    .on_close_window(cx.listener(|this, _, window, cx| this.close(window, cx)))
                    .child(div().text_sm().child("Timora")),
            )
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("workspace-panels")
                        .child(
                            resizable_panel()
                                .size(px(260.))
                                .size_range(px(180.)..px(480.))
                                .child(self.explorer.clone()),
                        )
                        .child(resizable_panel().child(self.queries.clone())),
                ),
            )
            .child(StatusBar::new().left(status))
    }
}
